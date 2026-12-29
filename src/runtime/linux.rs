//! Linux-only Unix-domain transport. No socket is created in standalone mode.
use super::{
    activity::Sample,
    check_layout, frame_loop,
    metrics::{Monitor, Publication},
    rescan, valid_probe, wait, Activity, PollFd, IO, PROBE,
};
use crate::{Engine, Result};
use std::fs::{self, DirBuilder, Metadata};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[path = "proxy.rs"]
mod proxy;

const CLIENTS: usize = 4;
const TIMEOUT: Duration = Duration::from_secs(60);
const SUMMARY: Duration = Duration::from_secs(60);
const IN: i16 = 1;
static STOP: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct Address {
    family: u16,
    path: [u8; 108],
}

extern "C" {
    fn geteuid() -> u32;
    fn umask(mask: u32) -> u32;
    fn signal(sig: i32, handler: usize) -> usize;
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn connect(fd: i32, address: *const Address, len: u32) -> i32;
    fn listen(fd: i32, backlog: i32) -> i32;
}

fn stop() -> bool {
    STOP.load(Ordering::Relaxed)
}

extern "C" fn terminate(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

struct Signals(Vec<(i32, usize)>);

impl Signals {
    fn install() -> Result<Self> {
        STOP.store(false, Ordering::Relaxed);
        let mut saved = Self(Vec::new());
        for sig in [15, 2] {
            // SIGTERM and SIGINT, including PID 1
            // SAFETY: a permanent C-ABI handler doing only an atomic store.
            let old = unsafe { signal(sig, terminate as *const () as usize) };
            if old == usize::MAX {
                return Err(IO);
            }
            saved.0.push((sig, old));
        }
        Ok(saved)
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for &(sig, old) in &self.0 {
            // SAFETY: restore the disposition returned by signal for this signal.
            unsafe {
                signal(sig, old);
            }
        }
    }
}

fn path(dir: &Path) -> io::Result<PathBuf> {
    let volume = dir.canonicalize()?;
    let digest = crate::codec::sha256(volume.as_os_str().as_bytes());
    let scope = digest.get(..24).ok_or(ErrorKind::InvalidData)?;
    // SAFETY: geteuid has no parameters or memory preconditions.
    let uid = unsafe { geteuid() };
    Ok(PathBuf::from(format!("/tmp/mpx-{uid}-{scope}/player.sock")))
}

fn private_directory_mode(mode: u32) -> bool {
    // A setgid /tmp can pass this bit to the child created with mode 0700.
    matches!(mode, 0o700 | 0o2700)
}

fn private(path: &Path, directory: bool) -> io::Result<Metadata> {
    let m = path.symlink_metadata()?;
    let mode = m.mode() & 0o7777;
    let ok = if directory {
        m.is_dir() && private_directory_mode(mode)
    } else {
        m.file_type().is_socket() && m.nlink() == 1 && mode == 0o600
    };
    if !ok || m.uid() != unsafe { geteuid() } {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(m)
}

fn same(path: &Path, original: &Metadata) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.dev() == original.dev() && m.ino() == original.ino())
}

// std's blocking connect can wait forever on a full Unix accept queue. Linux
// AF_UNIX connects immediately or fails (EAGAIN when full) in nonblocking mode.
fn connect_to(path: &Path) -> io::Result<UnixStream> {
    const UNIX: i32 = 1;
    const STREAM: i32 = 1;
    const NONBLOCK: i32 = 0o4000;
    const CLOEXEC: i32 = 0o2000000;
    let bytes = path.as_os_str().as_bytes();
    let mut address = Address {
        family: UNIX as u16,
        path: [0; 108],
    };
    if bytes.len() >= address.path.len() {
        return Err(ErrorKind::InvalidInput.into());
    }
    address.path[..bytes.len()].copy_from_slice(bytes);
    // SAFETY: Linux sockaddr_un is a family followed by 108 bytes. The
    // successful socket descriptor is immediately transferred to UnixStream.
    let raw = unsafe { socket(UNIX, STREAM | NONBLOCK | CLOEXEC, 0) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let peer = unsafe { UnixStream::from_raw_fd(raw) };
    if unsafe { connect(raw, &address, (2 + bytes.len() + 1) as u32) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(peer)
}

fn client(dir: &Path) -> io::Result<UnixStream> {
    let socket = path(dir)?;
    let parent = socket.parent().ok_or(ErrorKind::InvalidInput)?;
    let root = private(parent, true)?;
    let node = private(&socket, false)?;
    let peer = connect_to(&socket)?;
    if !same(parent, &root) || !same(&socket, &node) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(peer)
}

pub(super) fn proxy(dir: &Path) -> io::Result<()> {
    proxy::pump(client(dir)?)
}

pub(super) fn health(dir: &Path) -> io::Result<()> {
    let mut peer = client(dir)?;
    let deadline = Instant::now() + Duration::from_secs(1);
    peer.set_nonblocking(false)?;
    peer.set_write_timeout(Some(Duration::from_secs(1)))?;
    peer.write_all(PROBE.as_bytes())?;
    let mut line = [0; 256];
    let mut used = 0;
    while used < line.len() {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(ErrorKind::TimedOut)?;
        peer.set_read_timeout(Some(left))?;
        let n = peer.read(&mut line[used..])?;
        if n == 0 {
            break;
        }
        used += n;
        if line[..used].contains(&b'\n') {
            return if valid_probe(&line[..used]) {
                Ok(())
            } else {
                Err(ErrorKind::InvalidData.into())
            };
        }
    }
    Err(ErrorKind::UnexpectedEof.into())
}

struct Endpoint {
    socket: PathBuf,
    root: Metadata,
    bound: Option<Metadata>,
}

impl Endpoint {
    fn prepare(dir: &Path) -> io::Result<Self> {
        let socket = path(dir)?;
        let parent = socket.parent().ok_or(ErrorKind::InvalidInput)?;
        match DirBuilder::new().mode(0o700).create(parent) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        let root = private(parent, true)?;
        match private(&socket, false) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(stale) => match connect_to(&socket) {
                Err(e)
                    if e.kind() == ErrorKind::ConnectionRefused
                        && same(parent, &root)
                        && same(&socket, &stale) =>
                {
                    fs::remove_file(&socket)?
                }
                Err(e) => return Err(e),
                Ok(_) => return Err(ErrorKind::AddrInUse.into()),
            },
        }
        Ok(Self {
            socket,
            root,
            bound: None,
        })
    }

    fn bind(&mut self) -> io::Result<UnixListener> {
        let parent = self.socket.parent().ok_or(ErrorKind::InvalidInput)?;
        if !same(parent, &self.root) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        private(parent, true)?;
        // Bind only after the startup worker has joined and before spawning
        // clients. There are no other threads creating files under this umask.
        let previous = unsafe { umask(0o177) };
        let bound = UnixListener::bind(&self.socket);
        unsafe {
            umask(previous);
        }
        let listener = bound?;
        // Only remember a verified socket for deletion. A replacement file
        // or symlink must never become a cleanup target.
        self.bound = Some(private(&self.socket, false)?);
        // SAFETY: this live descriptor is a listening Unix stream socket.
        if unsafe { listen(listener.as_raw_fd(), CLIENTS as i32) } < 0 {
            return Err(io::Error::last_os_error());
        }
        listener.set_nonblocking(true)?;
        Ok(listener)
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let Some(parent) = self.socket.parent() else {
            return;
        };
        if same(parent, &self.root) {
            if self.bound.as_ref().is_some_and(|m| same(&self.socket, m)) {
                let _ = fs::remove_file(&self.socket);
            }
            let _ = fs::remove_dir(parent);
        }
    }
}

fn classify(e: &io::Error) -> &'static str {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "timeout",
        ErrorKind::PermissionDenied => "permission",
        ErrorKind::AddrInUse => "busy",
        _ => "io",
    }
}

type Shared = Arc<Mutex<Activity>>;

fn log(activity: &Shared) -> MutexGuard<'_, Activity> {
    activity.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn session(peer: &UnixStream, engine: &Engine, activity: &Shared, monitor: Option<Arc<Monitor>>) {
    let mut counted = false;
    let mut output = BufWriter::new(peer);
    let result = frame_loop(BufReader::new(peer), stop, |line, invalid| {
        let sample = if let Some(monitor) = &monitor {
            monitor.frame(engine, line, invalid, &mut output, stop)?
        } else {
            let response = invalid.unwrap_or_else(|| crate::transport::reply(engine, line));
            response.write(&mut output)?;
            Sample::frame(line, &response)
        };
        if let Some(sample) = sample {
            log(activity).request(!counted, sample);
            counted = true;
        }
        Ok(())
    });
    if let Err(e) = result {
        if !stop() {
            log(activity).failure("session", classify(&e));
        }
    }
    if counted {
        log(activity).closed();
    }
}

// Weak references let finished workers close their sockets immediately. On
// shutdown, wake blocked readers and writers before joining any worker.
#[derive(Default)]
struct Clients(Vec<(Weak<UnixStream>, JoinHandle<()>)>);

impl Clients {
    fn admit(
        &mut self,
        peer: UnixStream,
        engine: &Arc<Engine>,
        activity: &Shared,
        monitor: Option<Arc<Monitor>>,
    ) -> io::Result<()> {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].1.is_finished() {
                let (_, job) = self.0.swap_remove(i);
                if job.join().is_err() {
                    log(activity).failure("session", "internal");
                }
            } else {
                i += 1;
            }
        }
        if self.0.len() >= CLIENTS {
            log(activity).failure("listener", "capacity");
            return Ok(());
        }
        peer.set_read_timeout(Some(TIMEOUT))?;
        peer.set_write_timeout(Some(TIMEOUT))?;
        let peer = Arc::new(peer);
        let handle = Arc::downgrade(&peer);
        let engine = Arc::clone(engine);
        let activity = Arc::clone(activity);
        let job =
            thread::Builder::new().spawn(move || session(&peer, &engine, &activity, monitor))?;
        self.0.push((handle, job));
        Ok(())
    }
}

impl Drop for Clients {
    fn drop(&mut self) {
        STOP.store(true, Ordering::Relaxed);
        for (handle, _) in &self.0 {
            if let Some(peer) = handle.upgrade() {
                let _ = peer.shutdown(Shutdown::Both);
            }
        }
        for (_, job) in self.0.drain(..) {
            let _ = job.join();
        }
    }
}

fn serve(listener: UnixListener, dir: &Path, engine: Engine, activity: &Shared) -> io::Result<()> {
    let mut clients = Clients::default();
    engine.stay_ready();
    let engine = Arc::new(engine);
    let monitor = Monitor::configure(
        std::env::var_os("MPX_OBSERVABILITY").as_deref(),
        &mut log(activity),
    );
    let mut publication = Publication::default();
    log(activity).ready(engine.count());
    let mut summary = Instant::now() + SUMMARY;
    while !stop() {
        if Instant::now() >= summary {
            // Validate the current snapshot and its source identity. Loading
            // a second library for each summary would double peak RAM.
            let count = check_layout(dir)
                .and_then(|()| super::verify_source(dir, &engine))
                .map(|()| engine.count())
                .ok();
            log(activity).summary(count);
            if let Some(monitor) = &monitor {
                let active = log(activity).active();
                monitor.publish(&mut publication, &engine, active, count.is_some());
            }
            summary = Instant::now() + SUMMARY;
        }
        let mut fds = [PollFd::new(listener.as_raw_fd(), IN)];
        match wait(&mut fds, 250) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
            Ok(()) if fds[0].revents == 0 || stop() => continue,
            _ => {}
        }
        match listener.accept() {
            Ok((peer, _)) => {
                if let Err(e) = clients.admit(peer, &engine, activity, monitor.clone()) {
                    log(activity).failure("session", classify(&e));
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(e) if e.kind() == ErrorKind::ConnectionAborted => {
                log(activity).failure("listener", "io")
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn lifecycle(dir: &Path, activity: &Shared) -> Result<&'static str> {
    // The scanner has its own lock. This lock serializes daemon ownership
    // across startup, stale socket recovery, serving and final cleanup.
    let _owner = crate::storage::lock(dir).map_err(|e| {
        log(activity).failure("startup", "busy");
        e
    })?;
    let mut endpoint = Endpoint::prepare(dir).map_err(|e| {
        log(activity).failure("startup", classify(&e));
        IO
    })?;
    let started = Instant::now();
    log(activity).index_start();
    let volume = dir.to_owned();
    let scan = thread::Builder::new()
        .spawn(move || rescan(&volume, true))
        .map_err(|_| {
            log(activity).failure("index", "io");
            IO
        })?;
    while !scan.is_finished() {
        if stop() {
            // The synchronous scanner has no cancellation interface. This is
            // PID 1: stop the whole process after cleanup, never detach an
            // active writer and return to a caller. Publication is atomic.
            drop(endpoint);
            log(activity).shutdown("interrupted");
            std::process::exit(0);
        }
        thread::sleep(Duration::from_millis(25));
    }
    let result = scan.join().unwrap_or(Err(IO));
    if stop() {
        return Ok("interrupted");
    }
    let engine = result.map_err(|e| {
        log(activity).failure("index", "storage");
        e
    })?;
    log(activity).index_complete(started.elapsed(), engine.count());
    endpoint
        .bind()
        .and_then(|listener| serve(listener, dir, engine, activity))
        .map_err(|e| {
            log(activity).failure("listener", classify(&e));
            IO
        })?;
    Ok("stopped")
}

pub(super) fn start(dir: &Path) -> Result<()> {
    let _signals = Signals::install()?;
    let activity = Arc::new(Mutex::new(Activity::new()));
    log(&activity).startup();
    let result = lifecycle(dir, &activity);
    log(&activity).shutdown(result.unwrap_or("failed"));
    result.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::tests::Volume;
    use std::io::BufRead;
    use std::os::unix::fs::{symlink, PermissionsExt};

    // Opt in on the Linux node only. This is the only test that binds a socket.
    #[test]
    #[ignore = "requires an isolated Linux node and private Unix socket"]
    fn resident_lifecycle() {
        let dir = Volume::new();
        let root = &dir.0;
        let socket = path(root).unwrap();
        let _owner = crate::storage::lock(root).unwrap();
        let engine = rescan(root, true).unwrap();
        let mut stale = Endpoint::prepare(root).unwrap();
        drop(stale.bind().unwrap());
        stale.bound = None; // leave a closed socket as after an abrupt exit
        drop(stale);
        assert!(private(&socket, false).is_ok());
        let mut endpoint = Endpoint::prepare(root).unwrap();
        let listener = endpoint.bind().unwrap();
        let activity = Arc::new(Mutex::new(Activity::new()));
        STOP.store(false, Ordering::Relaxed);
        thread::scope(|scope| {
            let worker = scope.spawn(|| serve(listener, root, engine, &activity));
            struct Halt;
            impl Drop for Halt {
                fn drop(&mut self) {
                    terminate(15);
                }
            }
            let halt = Halt;
            let mut clients = Vec::new();
            for _ in 0..CLIENTS {
                let mut peer = client(root).unwrap();
                peer.set_nonblocking(false).unwrap();
                peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                peer.write_all(b"!\n{").unwrap();
                let mut reader = BufReader::new(peer);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let reply = crate::json::parse(&line).unwrap();
                assert_eq!(
                    reply.get("error").and_then(crate::json::Value::as_str),
                    Some("invalid")
                );
                clients.push(reader);
            }
            assert!(health(root).is_err());
            drop(clients.pop());
            let deadline = Instant::now() + Duration::from_secs(3);
            while health(root).is_err() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(25));
            }
            drop(halt);
            worker.join().unwrap().unwrap();
            for mut reader in clients {
                assert!(reader.fill_buf().unwrap().is_empty());
            }
        });
        drop(endpoint);
        assert!(!socket.parent().unwrap().exists());
    }

    #[test]
    fn path_scopes_and_permission_checks_without_sockets() {
        let v = Volume::new();
        let root = &v.0;
        let p = path(root).unwrap();
        assert_eq!(path(&root.join(".")).unwrap(), p);
        let digest = crate::codec::sha256(root.as_os_str().as_bytes());
        assert_eq!(
            p,
            PathBuf::from(format!(
                "/tmp/mpx-{}-{}/player.sock",
                unsafe { geteuid() },
                &digest[..24]
            ))
        );
        assert!(private(root, true).is_ok());
        // chmod can silently clear special bits. Check all masks directly.
        for mode in 0..=0o7777 {
            assert_eq!(private_directory_mode(mode), matches!(mode, 0o2700 | 0o700));
        }
        fs::set_permissions(root, fs::Permissions::from_mode(0o710)).unwrap();
        assert!(private(root, true).is_err());
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        let file = root.join("node");
        fs::write(&file, b"retained").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(private(&file, false).is_err());
        symlink(root, root.join("link")).unwrap();
        assert!(private(&root.join("link"), true).is_err());
        let metadata = file.symlink_metadata().unwrap();
        fs::rename(&file, root.join("original")).unwrap();
        fs::write(&file, b"replacement").unwrap();
        assert!(!same(&file, &metadata));
    }
}
