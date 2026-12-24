//! A fixed, operator-selected process transport. The web view never sees the
//! transport command, executable, profile, or host filesystem.
use crate::{
    catalog::string,
    json::{self, Value as V},
    mac, scan,
    storage::{private_file, IO},
    Engine, Result,
};
use std::io::ErrorKind;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

// One monotonic deadline is assigned *before* queue admission. The same
// cancellation state is held by the web view, worker and transport. The
// mutex serializes cancellation with a single nonblocking write only. It
// must never be held while polling, waiting for a permit, or running a job.
#[derive(Clone)]
pub(crate) struct Request {
    until: Option<Instant>,
    cancellation: Arc<Mutex<Cancellation>>,
}

#[derive(Default)]
struct Cancellation {
    cancelled: bool,
    gate: Weak<Gate>,
}

impl Request {
    pub(crate) fn new(until: Option<Instant>) -> Self {
        Self {
            until,
            cancellation: Arc::default(),
        }
    }

    // A media stream can outlive an individual service request. Each read
    // gets its own budget while retaining the stream's cancellation state.
    pub(crate) fn for_block(&self, start: Instant) -> Self {
        Self {
            until: Some(
                self.until
                    .unwrap_or_else(|| start + Duration::from_secs(30)),
            ),
            cancellation: self.cancellation.clone(),
        }
    }

    pub(crate) fn expired(&self, now: Instant) -> bool {
        self.until.is_some_and(|end| now >= end)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancellation.lock().map_err(|_| IO)?.cancelled || self.expired(Instant::now()) {
            return Err(IO);
        }
        Ok(())
    }

    fn remaining(&self) -> Result<Duration> {
        self.check()?;
        self.until
            .ok_or(IO)?
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(IO)
    }

    // Returns true only if a successful reply is still admissible. Wake
    // permit waiters even when a different request still owns the pipes.
    pub(crate) fn cancel(&self) -> bool {
        let (live, gate) = {
            let mut state = self.cancellation.lock().unwrap_or_else(|e| e.into_inner());
            if state.cancelled {
                return false;
            }
            state.cancelled = true;
            (!self.expired(Instant::now()), state.gate.upgrade())
        };
        if let Some(gate) = gate {
            // Synchronize with the check immediately before wait_timeout.
            let _guard = gate.lock.lock().unwrap_or_else(|e| e.into_inner());
            gate.wake.notify_all();
        }
        live
    }

    fn write(&self, out: &mut impl Write, remaining: &[u8]) -> Result<usize> {
        // The service can also parse a final line at EOF. Reserve the
        // closing brace and newline for one atomic pipe write (POSIX
        // PIPE_BUF >= 512), so an abandoned prefix cannot be a command.
        let bytes = if remaining.len() > 512 {
            &remaining[..remaining.len() - 2]
        } else {
            remaining
        };
        let state = self.cancellation.lock().map_err(|_| IO)?;
        if state.cancelled || self.expired(Instant::now()) {
            return Err(IO);
        }
        match out.write(bytes) {
            Ok(0) => Err(IO),
            Ok(n) => Ok(n),
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => Ok(0),
            Err(_) => Err(IO),
        }
    }
}

// Let an interactive command or block of audio through before pending
// cover art. Periodically admit background work even during long playback.
#[derive(Default)]
struct Pending {
    active: Option<Request>,
    closed: bool,
    foreground: u32,
    background: u32,
    burst: u8,
}
#[derive(Default)]
struct Gate {
    lock: Mutex<Pending>,
    wake: Condvar,
}

impl Gate {
    fn stop(&self) {
        let active = {
            let mut state = self.lock.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            self.wake.notify_all();
            state.active.clone()
        };
        if let Some(request) = active {
            request.cancel();
        }
    }
}

struct Permit<'a>(&'a Gate);
impl<'a> Permit<'a> {
    fn wait(gate: &'a Arc<Gate>, priority: bool, request: &Request) -> Result<Self> {
        request.remaining()?;
        // Register before taking the gate. Cancellation releases its own
        // mutex before notifying this pipe, and never locks the other one.
        request.cancellation.lock().map_err(|_| IO)?.gate = Arc::downgrade(gate);
        let mut state = gate.lock.lock().map_err(|_| IO)?;
        if priority {
            state.foreground += 1
        } else {
            state.background += 1
        }
        loop {
            // Check even on a wake that makes us eligible. Timeout or
            // cancellation must also withdraw this waiter's priority claim.
            let Some(left) = request.remaining().ok().filter(|_| !state.closed) else {
                if priority {
                    state.foreground -= 1;
                } else {
                    state.background -= 1;
                }
                gate.wake.notify_all();
                return Err(IO);
            };
            let blocked = state.active.is_some()
                || if priority {
                    state.burst >= 6 && state.background > 0
                } else {
                    state.burst < 6 && state.foreground > 0
                };
            if !blocked {
                break;
            }
            state = gate.wake.wait_timeout(state, left).map_err(|_| IO)?.0;
        }
        state.active = Some(request.clone());
        if priority {
            state.foreground -= 1;
            state.burst = state.burst.saturating_add(1);
        } else {
            state.background -= 1;
            state.burst = 0;
        }
        Ok(Self(gate))
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        state.active = None;
        self.0.wake.notify_all();
    }
}
#[repr(C)]
struct Descriptor {
    fd: i32,
    events: i16,
    revents: i16,
}
extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
    fn poll(descriptors: *mut Descriptor, count: u32, ms: i32) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}
fn nonblock(fd: RawFd) -> Result<()> {
    // Darwin F_GETFL, F_SETFL, O_NONBLOCK. These are our fresh child pipes.
    let flags = unsafe { fcntl(fd, 3) };
    if flags < 0 || unsafe { fcntl(fd, 4, flags | 4) } < 0 {
        return Err(IO);
    }
    Ok(())
}
fn ready(fd: RawFd, events: i16, request: &Request) -> Result<()> {
    let mut desc = Descriptor {
        fd,
        events,
        revents: 0,
    };
    loop {
        // Short poll slices notice a closed view without treating a poll
        // interval as the request timeout. Round fractional milliseconds up.
        let ms = request.remaining()?.as_nanos().div_ceil(1_000_000).min(50) as i32;
        let ret = unsafe { poll(&mut desc, 1, ms) };
        if ret > 0 && desc.revents & events != 0 {
            return request.check();
        }
        if ret > 0 || (ret < 0 && std::io::Error::last_os_error().kind() != ErrorKind::Interrupted)
        {
            return Err(IO);
        }
    }
}
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};
const PROXY: &str = "kubectl -n mpx exec -i deployment/library-mpx -c mpx -- /app/mpx proxy";
static LOCAL: OnceLock<Engine> = OnceLock::new();
static DIR: OnceLock<PathBuf> = OnceLock::new();
static HOST: OnceLock<Hosted<Channel>> = OnceLock::new();
// The daemon retires idle clients after 60 seconds. Count from dispatch
// instead of reply arrival, since the response itself can be slow.
const MAX_REUSE_IDLE: Duration = Duration::from_secs(45);
trait Connection {
    fn alive(&mut self) -> bool {
        true
    }
    fn send(&mut self, data: &str, request: &Request) -> Result<V>;
}

struct Pipeline<C> {
    gate: Arc<Gate>,
    channel: Mutex<Option<(C, Instant)>>,
}

impl<C> Pipeline<C> {
    fn new() -> Self {
        Self {
            gate: Arc::default(),
            channel: Mutex::new(None),
        }
    }
}

struct Hosted<C> {
    main: Pipeline<C>,
    organizer: Pipeline<C>,
}

struct Channel {
    child: Child,
    reader: BufReader<ChildStdout>,
}
impl Drop for Channel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Channel {
    fn connect(request: &Request) -> Result<Channel> {
        request.check()?;
        let exe = option_env!("MPX_NATIVE_TRANSPORT").ok_or(IO)?;
        if !Path::new(exe).is_absolute() {
            return Err(IO);
        }
        let mut child = Command::new(exe)
            .args(["run", PROXY])
            .current_dir("/")
            .env_clear()
            .env("HOME", std::env::var_os("HOME").ok_or(IO)?)
            .env(
                "PATH",
                "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| IO)?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(IO);
        };
        let reader = BufReader::new(stdout);
        let connected = Self { child, reader };
        nonblock(connected.reader.get_ref().as_raw_fd())?;
        nonblock(connected.child.stdin.as_ref().ok_or(IO)?.as_raw_fd())?;
        request.check()?;
        Ok(connected)
    }
}
impl Connection for Channel {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None)) && self.reader.buffer().is_empty()
    }
    fn send(&mut self, data: &str, request: &Request) -> Result<V> {
        let pipe = self.child.stdin.as_mut().ok_or(IO)?;
        exchange(pipe, &mut self.reader, data, request)
    }
}

fn exchange(
    pipe: &mut (impl Write + AsRawFd),
    reader: &mut BufReader<impl Read + AsRawFd>,
    data: &str,
    request: &Request,
) -> Result<V> {
    request.remaining()?;
    if !data.ends_with('}') || data.contains(['\r', '\n']) {
        return Err("invalid");
    }
    let message = format!("{data}\n");
    let mut rest = message.as_bytes();
    while !rest.is_empty() {
        ready(pipe.as_raw_fd(), 4, request)?;
        // Revalidate under the cancellation lock after POLLOUT, on
        // every write, including the write completing a mutation.
        let n = request.write(pipe, rest)?;
        rest = &rest[n..];
    }
    let mut bytes = Vec::new();
    loop {
        request.check()?;
        if reader.buffer().is_empty() {
            ready(reader.get_ref().as_raw_fd(), 1, request)?;
        }
        let part = match reader.fill_buf() {
            Ok(v) if !v.is_empty() => v,
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {
                continue
            }
            _ => return Err(IO),
        };
        let newline = part.iter().position(|b| *b == b'\n');
        let n = newline.map(|p| p + 1).unwrap_or(part.len());
        if bytes.len() + n > 16 << 20 {
            return Err(IO);
        }
        bytes.extend_from_slice(&part[..n]);
        reader.consume(n);
        if newline.is_some() {
            break;
        }
    }
    request.check()?;
    let result = json::parse(std::str::from_utf8(&bytes).map_err(|_| IO)?)?;
    request.check()?;
    Ok(result)
}
impl<C: Connection> Hosted<C> {
    fn new() -> Self {
        Self {
            main: Pipeline::new(),
            organizer: Pipeline::new(),
        }
    }

    // An admitted organizer query can outlast the playback lease. Keep
    // both previews and edits on one separate, lazily connected pipe.
    fn request(
        &self,
        req: &V,
        request: &Request,
        connect: impl FnOnce(&Request) -> Result<C>,
    ) -> Result<V> {
        let op = string(req, "op")?;
        let pipeline = if matches!(op, "organize" | "detail") {
            &self.organizer
        } else {
            &self.main
        };
        let bytes = req.stringify();
        if bytes.len() > 65535 {
            return Err("invalid");
        }
        let _permit = Permit::wait(
            &pipeline.gate,
            matches!(op, "state" | "control" | "read" | "detail"),
            request,
        )?;
        // A permit is exclusive. Never introduce a second unbounded wait for
        // the channel, including during shutdown.
        request.check()?;
        let mut channel = pipeline.channel.try_lock().map_err(|_| IO)?;
        // Reap before writing anything. In particular, never replay an
        // edit or transport command after a failed or ambiguous exchange.
        if let Some((conn, last)) = channel.as_mut() {
            if last.elapsed() >= MAX_REUSE_IDLE || !conn.alive() {
                *channel = None;
            }
        }
        if channel.is_none() {
            request.check()?;
            *channel = Some((connect(request)?, Instant::now()))
        }
        request.check()?;
        let (conn, last) = channel.as_mut().ok_or(IO)?;
        *last = Instant::now();
        let response = conn.send(&bytes, request);
        let Ok(V::Object(mut fields)) = response else {
            // Failed exchanges may have partially sent a frame or left a
            // reply pending. Discard only this pipe. Never retry or fall back
            // to the other pipe, even if the outcome of a mutation is unknown.
            *channel = None;
            return Err(IO);
        };
        if fields.get("ok") == Some(&V::Bool(true)) {
            fields.remove("result").ok_or(IO)
        } else {
            Err(match fields.get("error").and_then(V::as_str) {
                Some("changed") => "changed",
                Some("invalid") => "invalid",
                Some("missing") => "missing",
                Some("range") => "range",
                _ => IO,
            })
        }
    }

    fn close(&self) {
        // Stop admission and interrupt both polls before waiting for either
        // channel. Taking each handle runs Channel::drop exactly once.
        self.main.gate.stop();
        self.organizer.gate.stop();
        for pipeline in [&self.main, &self.organizer] {
            let channel = pipeline
                .channel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(channel);
        }
    }
}

extern "C" fn close_host() {
    if let Some(host) = HOST.get() {
        host.close();
    }
}
// Editorial notes are local-only. Lookup keys and arbitrary fields from
// the private file must never enter a service reply or offline record.
fn note_url(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        && !host.is_empty()
        && !host.starts_with(':')
        && !host.contains(['@', '%'])
        && !s.contains('\\')
        && !s.chars().any(char::is_whitespace)
}

fn projected_notes(data: &V, is_artist: bool, list: &[V]) -> V {
    let target = if is_artist { "name" } else { "album_artist" };
    let notes = list
        .iter()
        .filter_map(|n| {
            let matches = |key: &str, field: &str| {
                let (Ok(a), Ok(b)) = (string(n, key), string(data, field)) else {
                    return false;
                };
                !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim())
            };
            let kind = string(n, "kind").ok()?;
            if !matches("artist", target) {
                return None;
            }
            match kind {
                "artist" => {}
                "album" if !is_artist && matches("album", "album") => {}
                "track" if !is_artist && matches("album", "album") && matches("track", "title") => {
                }
                _ => return None,
            }
            let text = string(n, "text").ok()?.trim();
            if text.is_empty()
                || text.len() > 16 * 1024
                || text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            {
                return None;
            }
            let mut fields = std::collections::BTreeMap::from([
                ("kind".into(), V::from(kind)),
                ("text".into(), V::from(text)),
            ]);
            for (key, limit) in [
                ("title", 512),
                ("source", 512),
                ("related", 512),
                ("url", 2048),
            ] {
                let Some(s) = n.get(key).and_then(V::as_str).map(str::trim) else {
                    continue;
                };
                if s.is_empty()
                    || s.len() > limit
                    || s.chars().any(char::is_control)
                    || (key == "url" && !note_url(s))
                {
                    continue;
                }
                fields.insert(key.into(), s.into());
            }
            Some(V::Object(fields))
        })
        .take(16)
        .collect();
    V::Array(notes)
}

fn notes(data: &mut V, is_artist: bool) {
    if let V::Object(fields) = data {
        fields.remove("notes");
    }
    let Some(path) = option_env!("MPX_NATIVE_NOTES") else {
        return;
    };
    let Ok(f) = private_file(Path::new(path)) else {
        return;
    };
    let mut buf = String::new();
    if f.take((1 << 20) + 1).read_to_string(&mut buf).is_err() || buf.len() > 1 << 20 {
        return;
    }
    let Ok(V::Array(list)) = json::parse(&buf) else {
        return;
    };
    let notes = projected_notes(data, is_artist, &list);
    if let V::Object(fields) = data {
        fields.insert("notes".into(), notes);
    }
}
pub(crate) fn desktop_request(hosted: bool, req: &V, request: &Request) -> Result<V> {
    request.check()?;
    let op = string(req, "op")?;
    let mut data = if hosted {
        HOST.get()
            .ok_or(IO)?
            .request(req, request, Channel::connect)?
    } else {
        let engine = LOCAL.get().ok_or(IO)?;
        request.check()?;
        engine.request(req)?
    };
    request.check()?;
    if matches!(op, "detail" | "artist") {
        notes(&mut data, op == "artist")
    }
    request.check()?;
    Ok(data)
}
pub fn desktop_rescan() -> Result<()> {
    let media = LOCAL.get().ok_or(IO)?.source()?;
    scan(DIR.get().ok_or(IO)?, &media, true).map(drop)
}
pub fn open(folder: Option<PathBuf>) -> Result<()> {
    let transport = option_env!("MPX_NATIVE_TRANSPORT").is_some();
    if let Some(path) = folder.or_else(|| option_env!("MPX_NATIVE_INDEX").map(PathBuf::from)) {
        let dir = path.canonicalize().map_err(|_| "missing")?;
        let local = Engine::open(&dir)?;
        DIR.set(dir).map_err(|_| IO)?;
        LOCAL.set(local).map_err(|_| IO)?;
    }
    if transport {
        // Cocoa's terminate: can exit without returning from the run loop.
        // SAFETY: the callback only uses process-lifetime state, is
        // idempotent, and is registered before any child can be started.
        if unsafe { atexit(close_host) } != 0 {
            return Err(IO);
        }
        HOST.set(Hosted::new()).map_err(|_| IO)?;
    }
    let result = mac::run(LOCAL.get().is_some(), transport);
    close_host();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::fd::FromRawFd;
    use std::thread;

    // Anonymous pipes exercise the same Darwin nonblocking write/poll
    // paths as the child transport, without starting a process or service.
    fn pipes() -> (File, File) {
        extern "C" {
            fn pipe(pair: *mut i32) -> i32;
        }
        let mut pair = [-1; 2];
        // SAFETY: pipe writes two fresh, owned descriptors on success.
        assert_eq!(unsafe { pipe(pair.as_mut_ptr()) }, 0);
        let (reader, writer) = unsafe { (File::from_raw_fd(pair[0]), File::from_raw_fd(pair[1])) };
        nonblock(reader.as_raw_fd()).unwrap();
        nonblock(writer.as_raw_fd()).unwrap();
        (reader, writer)
    }

    fn timed(ms: u64) -> Request {
        Request::new(Some(Instant::now() + Duration::from_millis(ms)))
    }

    // The production admission, reuse and error paths run unchanged. Only
    // the child endpoints are replaced by two pairs of anonymous pipes.
    struct NativePipe {
        writer: File,
        reader: BufReader<File>,
    }

    impl Connection for NativePipe {
        fn send(&mut self, bytes: &str, request: &Request) -> Result<V> {
            exchange(&mut self.writer, &mut self.reader, bytes, request)
        }
    }

    fn connection() -> (NativePipe, File, File) {
        let (input, writer) = pipes();
        let (output, reply) = pipes();
        (
            NativePipe {
                writer,
                reader: BufReader::new(output),
            },
            input,
            reply,
        )
    }

    fn received(input: &mut File, expected: &V) {
        ready(input.as_raw_fd(), 1, &timed(2000)).unwrap();
        let mut bytes = [0u8; 512];
        let n = input.read(&mut bytes).unwrap();
        assert_eq!(
            &bytes[..n],
            format!("{}\n", expected.stringify()).as_bytes()
        );
    }

    const OK: &[u8] = b"{\"ok\":true,\"result\":true}\n";

    #[test]
    fn preparation_after_long_track_reconnects_before_dispatch() {
        let host = Hosted::new();
        let prep = json::parse(r#"{"op":"detail","prepare":true}"#).unwrap();
        let (first, mut old, mut ack) = connection();
        ack.write_all(OK).unwrap();
        assert_eq!(
            host.request(&prep, &timed(1000), |_| Ok(first)),
            Ok(V::Bool(true))
        );
        received(&mut old, &prep);
        drop(ack);
        host.organizer.channel.lock().unwrap().as_mut().unwrap().1 =
            Instant::now() - Duration::from_secs(61);
        let (next, mut fresh, mut reply) = connection();
        reply.write_all(OK).unwrap();
        assert_eq!(
            host.request(&prep, &timed(1000), |_| Ok(next)),
            Ok(V::Bool(true))
        );
        received(&mut fresh, &prep);
        assert_eq!(old.read(&mut [0u8; 1]).unwrap(), 0);
        drop(reply);
        // A fresh connection failing after a write is dropped. Never reconnect
        // and repeat a command whose original outcome remains unknown.
        let edit = json::parse(r#"{"op":"organize","edit":{"mode":"reset"}}"#).unwrap();
        assert_eq!(
            host.request(&edit, &timed(1000), |_| panic!("unsafe retry")),
            Err(IO)
        );
        received(&mut fresh, &edit);
        assert_eq!(fresh.read(&mut [0u8; 1]).unwrap(), 0);
    }

    #[test]
    fn admitted_organizer_does_not_hold_the_playback_pipe_or_permit() {
        let host = Hosted::new();
        let (main, mut playback, mut answer) = connection();
        let (organizer, mut bulk, mut release) = connection();
        let state = json::parse(r#"{"op":"state","client":"test"}"#).unwrap();
        let browse = json::parse(r#"{"op":"organize","field":"genre"}"#).unwrap();
        let edit = json::parse(r#"{"op":"organize","edit":{"mode":"reset"}}"#).unwrap();
        answer.write_all(OK).unwrap();
        assert_eq!(
            host.request(&state, &timed(1000), |_| Ok(main)),
            Ok(V::Bool(true))
        );
        received(&mut playback, &state);
        assert!(host.organizer.channel.lock().unwrap().is_none());

        thread::scope(|scope| {
            let job = scope.spawn(|| host.request(&browse, &timed(5000), |_| Ok(organizer)));
            // Wait for actual admission, then withhold this reply until all
            // playback requests have finished. No lease-length sleep needed.
            received(&mut bulk, &browse);
            for req in [
                state.clone(),
                json::parse(r#"{"op":"control","action":"pause","rev":1}"#).unwrap(),
                json::parse(r#"{"op":"read"}"#).unwrap(),
                json::parse(r#"{"op":"artist"}"#).unwrap(),
            ] {
                answer.write_all(OK).unwrap();
                assert_eq!(
                    host.request(&req, &timed(500), |_| panic!("unexpected reconnect")),
                    Ok(V::Bool(true))
                );
                received(&mut playback, &req);
            }
            // A concurrent edit must still serialize with the query, and
            // expire without creating a third connection or sending bytes.
            assert_eq!(
                host.request(&edit, &timed(60), |_| panic!("unexpected reconnect")),
                Err(IO)
            );
            assert_eq!(
                bulk.read(&mut [0; 1]).unwrap_err().kind(),
                ErrorKind::WouldBlock
            );
            release.write_all(OK).unwrap();
            assert_eq!(job.join().unwrap(), Ok(V::Bool(true)));
        });
        release.write_all(OK).unwrap();
        assert_eq!(
            host.request(&edit, &timed(1000), |_| panic!("unexpected reconnect")),
            Ok(V::Bool(true))
        );
        received(&mut bulk, &edit);
        host.close();
        assert_eq!(playback.read(&mut [0; 1]).unwrap(), 0);
        assert_eq!(bulk.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn preparation_cannot_expire_the_playback_lease() {
        let host = Hosted::new();
        let (main, mut controls, mut ack) = connection();
        let (slow, mut input, mut reply) = connection();
        let prep = json::parse(r#"{"op":"detail","prepare":true}"#).unwrap();
        let heartbeat = json::parse(r#"{"op":"state","client":"test"}"#).unwrap();
        thread::scope(|scope| {
            let active = scope.spawn(|| host.request(&prep, &timed(5000), |_| Ok(slow)));
            received(&mut input, &prep);
            ack.write_all(OK).unwrap();
            assert_eq!(
                host.request(&heartbeat, &timed(500), |_| Ok(main)),
                Ok(V::Bool(true))
            );
            received(&mut controls, &heartbeat);
            reply.write_all(OK).unwrap();
            assert_eq!(active.join().unwrap(), Ok(V::Bool(true)));
        });
    }

    #[test]
    fn failed_organizer_connect_or_reply_never_retries_or_evicts_playback() {
        let host = Hosted::new();
        let (main, mut playback, mut answer) = connection();
        let state = json::parse(r#"{"op":"state"}"#).unwrap();
        let edit = json::parse(r#"{"op":"organize","edit":{"mode":"set"}}"#).unwrap();
        answer.write_all(OK).unwrap();
        assert_eq!(
            host.request(&state, &timed(1000), |_| Ok(main)),
            Ok(V::Bool(true))
        );
        received(&mut playback, &state);
        assert_eq!(host.request(&edit, &timed(1000), |_| Err(IO)), Err(IO));
        assert!(host.organizer.channel.lock().unwrap().is_none());
        let (organizer, mut bulk, reply) = connection();
        drop(reply); // The mutation is sent, but its outcome is unknown.
        assert_eq!(
            host.request(&edit, &timed(1000), |_| Ok(organizer)),
            Err(IO)
        );
        received(&mut bulk, &edit);
        assert_eq!(bulk.read(&mut [0; 1]).unwrap(), 0);
        assert!(host.organizer.channel.lock().unwrap().is_none());
        assert_eq!(
            playback.read(&mut [0; 1]).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        answer.write_all(OK).unwrap();
        assert_eq!(
            host.request(&state, &timed(1000), |_| panic!("main pipe lost")),
            Ok(V::Bool(true))
        );
        received(&mut playback, &state);
    }

    #[test]
    fn closing_both_pipes_interrupts_active_polls_and_prevents_reopening() {
        let host = Hosted::new();
        let (main, mut playback, _answer) = connection();
        let (organizer, mut bulk, _release) = connection();
        let state = json::parse(r#"{"op":"state"}"#).unwrap();
        let query = json::parse(r#"{"op":"organize"}"#).unwrap();
        thread::scope(|scope| {
            let first = scope.spawn(|| host.request(&state, &timed(5000), |_| Ok(main)));
            let second = scope.spawn(|| host.request(&query, &timed(5000), |_| Ok(organizer)));
            received(&mut playback, &state);
            received(&mut bulk, &query);
            let started = Instant::now();
            host.close();
            assert_eq!(first.join().unwrap(), Err(IO));
            assert_eq!(second.join().unwrap(), Err(IO));
            assert!(started.elapsed() < Duration::from_secs(2));
        });
        host.close();
        for req in [&state, &query] {
            assert_eq!(
                host.request(req, &timed(500), |_| panic!("reopened after shutdown")),
                Err(IO)
            );
        }
        assert_eq!(playback.read(&mut [0; 1]).unwrap(), 0);
        assert_eq!(bulk.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn queued_mutations_expire_or_cancel_before_the_permit_is_released() {
        let host = Hosted::new();
        let owner = Permit::wait(&host.main.gate, true, &timed(5000)).unwrap();
        let organizer = Permit::wait(&host.organizer.gate, false, &timed(5000)).unwrap();
        let edit = timed(5000);
        let (mut input, writer) = pipes();
        let run = |payload: &str, request: &Request, writer: File| {
            let value = json::parse(payload).unwrap();
            host.request(&value, request, |_| {
                let (reader, _) = pipes();
                Ok(NativePipe {
                    writer,
                    reader: BufReader::new(reader),
                })
            })
        };
        thread::scope(|scope| {
            let out = writer.try_clone().unwrap();
            let control = scope.spawn(|| {
                run(
                    r#"{"op":"control","action":"pause","rev":1}"#,
                    &timed(250),
                    out,
                )
            });
            let bulk = scope.spawn(|| {
                run(
                    r#"{"op":"organize","edit":{"mode":"reset"}}"#,
                    &edit,
                    writer,
                )
            });
            // Synchronize on actual admission rather than sleeping before
            // cancellation. Both waiters must leave while the owner is busy.
            let limit = Instant::now() + Duration::from_secs(2);
            loop {
                let waiting = (
                    host.main.gate.lock.lock().unwrap().foreground,
                    host.organizer.gate.lock.lock().unwrap().background,
                );
                if waiting == (1, 1) {
                    break;
                }
                assert!(Instant::now() < limit);
                thread::yield_now();
            }
            assert!(edit.cancel());
            assert_eq!(bulk.join().unwrap(), Err(IO));
            assert_eq!(control.join().unwrap(), Err(IO));
            for gate in [&host.main.gate, &host.organizer.gate] {
                let state = gate.lock.lock().unwrap();
                assert!(state.active.is_some());
                assert_eq!((state.foreground, state.background), (0, 0));
            }
        });
        drop(owner);
        drop(organizer);
        assert_eq!(input.read(&mut [0; 1]).unwrap(), 0);
        // Abandoned priority claims must not starve the next control or art.
        for priority in [false, true] {
            drop(Permit::wait(&host.main.gate, priority, &timed(1000)).unwrap());
        }
    }

    #[test]
    fn cancellation_after_poll_prevents_the_next_write() {
        let (mut input, mut writer) = pipes();
        let request = timed(1000);
        ready(writer.as_raw_fd(), 4, &request).unwrap();
        request.clone().cancel();
        assert_eq!(request.write(&mut writer, b"{}\n"), Err(IO));
        drop(writer);
        assert_eq!(input.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn cancelling_a_large_edit_leaves_an_invalid_prefix_even_at_eof() {
        let (mut input, mut writer) = pipes();
        let request = timed(1000);
        let frame = format!(
            "{{\"op\":\"organize\",\"edit\":{{\"values\":[\"{}\"]}}}}\n",
            "a".repeat(512)
        );
        assert!(json::parse(&frame).is_ok());
        let data = frame.as_bytes();
        ready(writer.as_raw_fd(), 4, &request).unwrap();
        let written = request.write(&mut writer, data).unwrap();
        assert_eq!(&data[written..], b"}\n");
        ready(writer.as_raw_fd(), 4, &request).unwrap();
        request.cancel();
        assert_eq!(request.write(&mut writer, &data[written..]), Err(IO));
        drop(writer);
        let mut delivered = String::new();
        input.read_to_string(&mut delivered).unwrap();
        assert_eq!(delivered.len(), written);
        assert!(json::parse(&delivered).is_err());
    }

    #[test]
    fn blocked_send_cannot_complete_a_frame_after_cancellation() {
        let (mut input, mut writer) = pipes();
        let (output, _reply) = pipes();
        let request = timed(3000);
        let mut sent = 0;
        let fill = [b' '; 4096];
        loop {
            match writer.write(&fill) {
                Ok(n) if n > 0 => sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                _ => panic!(),
            }
            assert!(sent <= 4 * 1024 * 1024);
        }
        let started = Instant::now();
        thread::scope(|scope| {
            let cancel = request.clone();
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(75));
                cancel.cancel();
            });
            let mut reader = BufReader::new(output);
            assert_eq!(
                exchange(&mut writer, &mut reader, r#"{"op":"control"}"#, &request),
                Err(IO)
            );
        });
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(writer);
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes.len(), sent);
        assert!(!bytes.contains(&b'\n'));
    }

    #[test]
    fn response_timeout_uses_original_deadline_even_after_partial_input() {
        let (mut received, mut writer) = pipes();
        let (output, mut response) = pipes();
        response.write_all(b"{").unwrap();
        let mut reader = BufReader::new(output);
        let deadline = Instant::now() + Duration::from_millis(130);
        let request = Request::new(Some(deadline));
        let result = exchange(&mut writer, &mut reader, "{}", &request);
        assert_eq!(result, Err(IO));
        assert!(Instant::now() >= deadline);
        assert!(deadline.elapsed() < Duration::from_secs(2));
        drop(writer);
        let mut data = String::new();
        received.read_to_string(&mut data).unwrap();
        assert_eq!(data, "{}\n");
    }

    #[test]
    fn poll_slices_do_not_shorten_the_deadline() {
        let (_input, mut writer) = pipes();
        let (output, mut response) = pipes();
        let mut reader = BufReader::new(output);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(125));
                response.write_all(b"{\"ok\":true}\n").unwrap();
            });
            let reply = exchange(&mut writer, &mut reader, "{}", &timed(2000)).unwrap();
            assert_eq!(reply.get("ok").and_then(V::as_bool), Some(true));
        });
    }

    #[test]
    fn notes_only_expose_matching_display_fields() {
        let data =
            json::parse(r#"{"album_artist":"X","name":"X","album":"Y","title":"Z"}"#).unwrap();
        let items=json::parse(r#"[
            {"kind":"track","artist":"x","album":"Y","track":"Z","text":" Body ","title":"T",
             "source":"S","url":"https://example.invalid/ref","related":"R","extra":{"hidden":true}},
            {"kind":"artist","artist":" X ","text":"Entry","url":"https://user@example.invalid",
             "source":{"object":true},"unknown":"ignored"},
            {"kind":"album","artist":"X","album":"Y","text":"A","url":"file:///ignored"},
            {"kind":"album","artist":"X","album":"B","text":"wrong"},
            {"kind":"track","artist":"X","album":"Y","track":"B","text":"wrong"},
            {"kind":"artist","artist":"X","text":["wrong"]},
            {"kind":"artist","artist":"X","text":"  "},
            {"kind":"artist","artist":"Y","text":"wrong"}
        ]"#).unwrap();
        let list = items.as_array().unwrap();
        let artist = json::parse(r#"[{"kind":"artist","text":"Entry"}]"#).unwrap();
        assert_eq!(projected_notes(&data, true, list), artist);
        assert_eq!(projected_notes(&data,false,list),json::parse(r#"[
            {"kind":"track","text":"Body","title":"T","source":"S","url":"https://example.invalid/ref","related":"R"},
            {"kind":"artist","text":"Entry"},{"kind":"album","text":"A"}
        ]"#).unwrap());
        let many = vec![list[1].clone(); 30];
        assert_eq!(
            projected_notes(&data, true, &many)
                .as_array()
                .unwrap()
                .len(),
            16
        );
    }
}
