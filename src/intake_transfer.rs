//! Sender for one confirmed desktop copy. Only the operator supplies argv.
//! The private receiver owns all destination paths, conflict checks and links.
use crate::{codec::Sha256, json, storage};
use std::ffi::{c_char, CStr, CString};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const BLOCK: usize = 256 * 1024;
const MAX_BYTES: u64 = 1 << 30;
const LINE: usize = 32768;
const IDLE: Duration = Duration::from_secs(300);
const EXIT: Duration = Duration::from_secs(10);
const PUBLISH: Duration = Duration::from_secs(1800);
// Leave time for EOF, termination and reaping before the desktop's 2400 s limit.
const OVERALL: Duration = Duration::from_secs(2350);
const CANCEL_TICK: Duration = Duration::from_millis(100);
const READ: i16 = 1;
const WRITE: i16 = 4;

#[cfg(target_os = "macos")]
const NONBLOCK: i32 = 4;
#[cfg(target_os = "linux")]
const NONBLOCK: i32 = 0o4000;
#[cfg(target_os = "macos")]
const NOFOLLOW: i32 = 0x100;
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const NOFOLLOW: i32 = 0o100000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const NOFOLLOW: i32 = 0o400000;

#[cfg(target_os = "macos")]
type Nfds = u32;
#[cfg(target_os = "linux")]
type Nfds = usize;
#[cfg(target_os = "macos")]
type Mode = u16;
#[cfg(target_os = "linux")]
type Mode = u32;

#[repr(C)]
struct PollFd {
    fd: RawFd,
    events: i16,
    revents: i16,
}

extern "C" {
    fn getuid() -> u32;
    fn getppid() -> i32;
    fn umask(mask: Mode) -> Mode;
    fn flock(fd: RawFd, op: i32) -> i32;
    fn openat(dir: RawFd, name: *const c_char, flags: i32, ...) -> i32;
    fn unlinkat(dir: RawFd, name: *const c_char, flags: i32) -> i32;
    fn fcntl(fd: RawFd, op: i32, ...) -> i32;
    fn poll(fd: *mut PollFd, n: Nfds, ms: i32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
    fn kill(pid: i32, sig: i32) -> i32;
}

fn require(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ErrorKind::InvalidData.into())
    }
}

static CANCELLED: AtomicBool = AtomicBool::new(false);
extern "C" fn cancel(_: i32) {
    CANCELLED.store(true, Ordering::Relaxed);
}

struct Bounds {
    parent: i32,
    end: Instant,
    idle: Duration,
}

impl Bounds {
    fn new() -> Self {
        Self {
            // SAFETY: getppid takes no arguments.
            parent: unsafe { getppid() },
            end: Instant::now() + OVERALL,
            idle: IDLE,
        }
    }

    fn check(&self) -> io::Result<()> {
        // Also abandon an operator job if its launching process disappeared.
        // SAFETY: getppid takes no arguments.
        if CANCELLED.load(Ordering::Relaxed) || self.parent != unsafe { getppid() } {
            return Err(ErrorKind::Interrupted.into());
        }
        if Instant::now() >= self.end {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    // Only positive I/O progress buys another idle interval. Poll readiness
    // alone cannot make a large blocking write safe on a nearly full pipe.
    fn progress(
        &self,
        fd: RawFd,
        events: i16,
        mut op: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        let deadline = self.end.min(Instant::now() + self.idle);
        loop {
            self.check()?;
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or(ErrorKind::TimedOut)?;
            let ms = left.min(CANCEL_TICK).as_millis().max(1) as i32;
            let mut p = PollFd {
                fd,
                events,
                revents: 0,
            };
            // SAFETY: one live, writable pollfd, held for this call.
            let result = match unsafe { poll(&mut p, 1, ms) } {
                -1 => Err(io::Error::last_os_error()),
                0 => continue,
                _ => {
                    self.check()?;
                    op()
                }
            };
            match result {
                Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => {
                    continue
                }
                other => return other,
            }
        }
    }
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: F_GETFL and F_SETFL use the same integer ABI on both targets.
    let flags = unsafe { fcntl(fd, 3) };
    if flags < 0 || unsafe { fcntl(fd, 4, flags | NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct Lock<'a> {
    path: &'a Path,
    file: File,
}

impl<'a> Lock<'a> {
    fn take(path: &'a Path) -> io::Result<Self> {
        // Reject existing special files before trying to open them for writing.
        match path.symlink_metadata() {
            Ok(m) => require(m.is_file() && m.nlink() == 1)?,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(NOFOLLOW | NONBLOCK)
            .open(path)?;
        let lock = Self { path, file };
        lock.verify()?;
        // SAFETY: flock on our open descriptor, LOCK_EX | LOCK_NB.
        require(unsafe { flock(lock.file.as_raw_fd(), 2 | 4) } == 0)?;
        lock.verify()?;
        Ok(lock)
    }

    fn verify(&self) -> io::Result<()> {
        let m = self.file.metadata()?;
        let named = self.path.symlink_metadata()?;
        // SAFETY: getuid has no arguments.
        require(
            m.is_file()
                && m.uid() == unsafe { getuid() }
                && m.nlink() == 1
                && named.is_file()
                && named.dev() == m.dev()
                && named.ino() == m.ino(),
        )
    }
}

fn suffix(ext: &str) -> io::Result<&str> {
    match ext {
        ".wave" => Ok(".wav"),
        ".aac" | ".aif" | ".aiff" | ".alac" | ".ape" | ".dff" | ".dsf" | ".flac" | ".m4a"
        | ".m4b" | ".mka" | ".mp3" | ".mpc" | ".oga" | ".ogg" | ".opus" | ".wav" | ".wma"
        | ".wv" => Ok(ext),
        _ => Err(ErrorKind::InvalidInput.into()),
    }
}

fn executable(header: &[u8]) -> bool {
    const HEADERS: &[&[u8]] = &[
        b"#!",
        b"MZ",
        b"\x7fELF",
        b"\xcf\xfa\xed\xfe",
        b"\xce\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xfe\xed\xfa\xce",
        b"\xca\xfe\xba\xbe",
        b"\xca\xfe\xba\xbf",
    ];
    HEADERS.iter().any(|magic| header.starts_with(magic))
}

fn scratch_open(dir: &File, name: &CStr, access: i32) -> io::Result<File> {
    #[cfg(target_os = "macos")]
    const CLOEXEC: i32 = 0x1000000;
    #[cfg(target_os = "linux")]
    const CLOEXEC: i32 = 0o2000000;
    let flags = NOFOLLOW | NONBLOCK | CLOEXEC | access;
    // SAFETY: the directory and NUL-terminated component remain live, and
    // the creation mode is passed as a promoted integer.
    let fd = unsafe { openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600i32) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful open returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn detach_scratch(
    dir: &File,
    name: &CStr,
    writer: &File,
    reader: io::Result<File>,
) -> io::Result<File> {
    let unlink = |reader: &File| -> io::Result<()> {
        let m = writer.metadata()?;
        let named = reader.metadata()?;
        require(
            m.is_file()
                && m.len() == 0
                && m.nlink() == 1
                && m.dev() == named.dev()
                && m.ino() == named.ino(),
        )?;
        // SAFETY: same pinned directory and verified leaf as openat above.
        if unsafe { unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    let result = reader.and_then(|file| unlink(&file).map(|()| file));
    if result.is_err() {
        // A failed open or stat must still try to remove our empty file.
        // Verify the name afresh, never unlink an ambiguous replacement,
        // and retain the original error even if cleanup succeeds.
        let _ = scratch_open(dir, name, 0).and_then(|file| unlink(&file));
    }
    result
}

fn scratch() -> io::Result<(File, File)> {
    // Unlink before writing the first byte. No pathname to reopen, exchange
    // or recursively delete. Even a hard kill releases the anonymous stage.
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(NOFOLLOW | NONBLOCK)
        .open(std::env::temp_dir().canonicalize()?)?;
    let parent = dir.metadata()?;
    // SAFETY: getuid has no arguments.
    let uid = unsafe { getuid() };
    require(
        parent.is_dir()
            && (parent.uid() == uid || parent.uid() == 0)
            && (parent.mode() & 0o022 == 0 || parent.mode() & 0o1000 != 0),
    )?;
    let nonce = storage::nonce().map_err(|_| ErrorKind::Other)?;
    let name = CString::new(format!(".mpx-intake-{nonce}"))?;
    // Reserve space for the reader before creating a named file. Otherwise
    // descriptor exhaustion could also prevent the cleanup identity check.
    let reserve = dir.try_clone()?;
    // O_CREAT | O_EXCL | O_RDWR, relative to the pinned parent.
    #[cfg(target_os = "macos")]
    const CREATE: i32 = 0x200 | 0x800 | 2;
    #[cfg(target_os = "linux")]
    const CREATE: i32 = 0o100 | 0o200 | 2;
    let file = scratch_open(&dir, &name, CREATE)?;
    drop(reserve);
    let reader = detach_scratch(&dir, &name, &file, scratch_open(&dir, &name, 0))?;
    let m = file.metadata()?;
    require(m.uid() == uid && m.mode() & 0o7777 == 0o600 && m.nlink() == 0)?;
    Ok((file, reader))
}

struct Stage {
    source: File,
    original: std::fs::Metadata,
    file: File,
    signature: String,
    size: u64,
    digest: String,
}

impl Stage {
    fn read(mut input: File, bounds: &Bounds) -> io::Result<Self> {
        let before = input.metadata()?;
        let size = before.len();
        // The desktop passes its completed, rewound file. Pipe EOF cannot
        // distinguish a complete recording from an interrupted producer.
        require(
            before.is_file()
                && before.nlink() <= 1
                && before.mode() & 0o111 == 0
                && (1..=MAX_BYTES).contains(&size)
                && input.stream_position()? == 0,
        )?;
        let (mut writer, file) = scratch()?;
        let mut hash = Sha256::new();
        let mut offset = 0;
        let mut header = [0u8; 8];
        let mut buf = vec![0; BLOCK];
        // Read exactly the original extent, independent of seeks on another
        // copy of the launcher's open file description.
        while offset < size {
            bounds.check()?;
            let limit = BLOCK.min((size - offset) as usize);
            let n = input.read_at(&mut buf[..limit], offset)?;
            require(n > 0)?;
            let start = offset as usize;
            offset += n as u64;
            if start < header.len() {
                let take = n.min(header.len() - start);
                header[start..start + take].copy_from_slice(&buf[..take]);
            }
            writer.write_all(&buf[..n])?;
            hash.update(&buf[..n]);
        }
        require(!executable(&header[..header.len().min(size as usize)]))?;
        // Keep only the read-only handle to the stage. Its offset is
        // independent of the writer, and the receiver verifies the hash.
        drop(writer);
        let meta = file.metadata()?;
        require(meta.len() == size && meta.nlink() == 0)?;
        let stage = Self {
            source: input,
            original: before,
            file,
            signature: storage::signature(&meta),
            size,
            digest: hash.finish(),
        };
        stage.verify()?;
        Ok(stage)
    }

    fn verify(&self) -> io::Result<()> {
        // signature includes device, inode, size, mtime and ctime. Keep
        // checking the confirmed descriptor through the receiver exchange.
        let source = self.source.metadata()?;
        require(
            source.is_file()
                && source.nlink() == self.original.nlink()
                && source.mode() & 0o111 == 0
                && storage::signature(&source) == storage::signature(&self.original),
        )?;
        let meta = self.file.metadata()?;
        require(
            meta.is_file()
                && meta.nlink() == 0
                && meta.mode() & 0o7777 == 0o600
                && self.signature == storage::signature(&meta),
        )
    }
}

struct Job {
    child: Child,
    reaped: bool,
}

impl Job {
    fn start(command: &mut Command, bounds: &Bounds) -> io::Result<Self> {
        // Both fixed children get the same allowlist. In particular the
        // desktop's parent marker ends at the sender.
        command.env_clear();
        for key in ["HOME", "PATH"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        bounds.check()?;
        let child = command.process_group(0).stderr(Stdio::null()).spawn()?;
        Ok(Self {
            child,
            reaped: false,
        })
    }

    fn finish(&mut self, bounds: &Bounds) -> io::Result<()> {
        let mut delay = Duration::from_millis(1);
        loop {
            bounds.check()?;
            if let Some(status) = self.child.try_wait()? {
                self.reaped = true;
                return require(status.success());
            }
            let remaining = bounds.end.saturating_duration_since(Instant::now());
            std::thread::sleep(delay.min(remaining));
            delay = (delay * 2).min(Duration::from_millis(20));
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        // EOF gives the receiver an opportunity to discard any partial copy.
        // Keep the child unreaped until signalling its private process group,
        // so its PID cannot be reassigned underneath the cleanup.
        let receiver = self.child.stdin.take().is_some();
        self.child.stdout.take();
        if receiver {
            std::thread::sleep(Duration::from_secs(1));
        }
        let pid = self.child.id() as i32;
        if pid > 1 {
            // SAFETY: this is our unreaped child and its own process group.
            unsafe {
                kill(-pid, 9);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn send(
    out: &mut (impl Write + AsRawFd),
    mut data: &[u8],
    bounds: &Bounds,
    before_write: impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    while !data.is_empty() {
        let n = bounds.progress(out.as_raw_fd(), WRITE, || {
            before_write()?;
            out.write(data)
        })?;
        require(n > 0)?;
        data = &data[n..];
    }
    Ok(())
}

fn commit(
    out: &mut (impl Write + AsRawFd),
    stage: &Stage,
    lock: &Lock<'_>,
    bounds: &Bounds,
) -> io::Result<()> {
    // A full pipe can stall after the final data block. Verify ownership
    // after readiness, including every interrupted, blocked or short retry.
    send(out, b"\"commit\"\n", bounds, || {
        stage.verify()?;
        bounds.check()?;
        lock.verify()
    })
}

fn reply(input: &mut std::process::ChildStdout, bounds: &Bounds) -> io::Result<String> {
    let mut line = vec![0; LINE];
    let mut used = 0;
    loop {
        let n = bounds.progress(input.as_raw_fd(), READ, || input.read(&mut line[used..]))?;
        require(n > 0)?;
        let start = used;
        used += n;
        // One response per turn. Never carry extra data into the next turn.
        if let Some(pos) = line[start..used].iter().position(|&b| b == b'\n') {
            require(pos + 1 == n)?;
            let text = std::str::from_utf8(&line[..used]).map_err(|_| ErrorKind::InvalidData)?;
            let value = json::parse(text).map_err(|_| ErrorKind::InvalidData)?;
            return value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| ErrorKind::InvalidData.into());
        }
        require(used < LINE)?;
    }
}

fn transfer(
    stage: &mut Stage,
    suffix: &str,
    command: &[String],
    lock: &Lock<'_>,
    bounds: &Bounds,
) -> io::Result<()> {
    let mut receiver = Command::new(&command[0]);
    receiver
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    stage.verify()?;
    lock.verify()?;
    let mut job = Job::start(&mut receiver, bounds)?;
    let out = job.child.stdin.as_mut().ok_or(ErrorKind::BrokenPipe)?;
    let input = job.child.stdout.as_mut().ok_or(ErrorKind::BrokenPipe)?;
    nonblocking(out.as_raw_fd())?;
    nonblocking(input.as_raw_fd())?;

    // Fixed ASCII folder, lowercase SHA-256 and a literal allowlisted suffix.
    // No original filename or tag can become a path or a JSON fragment.
    let offer = format!(
        "[[\"MPX Imports\", \"{0}{suffix}\"], {1}, \"{0}\"]\n",
        stage.digest, stage.size
    );
    send(out, offer.as_bytes(), bounds, || Ok(()))?;
    let first = reply(input, bounds)?;
    let outcome = if first == "send" {
        stage.verify()?;
        let mut buf = vec![0; BLOCK];
        let mut left = stage.size;
        while left > 0 {
            let n = stage.file.read(&mut buf[..BLOCK.min(left as usize)])?;
            require(n > 0)?;
            send(out, &buf[..n], bounds, || Ok(()))?;
            left -= n as u64;
        }
        commit(out, stage, lock, bounds)?;
        reply(input, bounds)?
    } else {
        require(matches!(first.as_str(), "skipped" | "conflicts"))?;
        first
    };
    require(matches!(
        outcome.as_str(),
        "copied" | "skipped" | "conflicts"
    ))?;
    stage.verify()?;
    send(out, b"\"done\"\n", bounds, || Ok(()))?;
    require(reply(input, bounds)? == "done")?;
    job.child.stdin.take();
    let exit = Bounds {
        end: bounds.end.min(Instant::now() + EXIT),
        ..*bounds
    };
    let mut trailer = [0; 1];
    require(exit.progress(input.as_raw_fd(), READ, || input.read(&mut trailer))? == 0)?;
    job.finish(&exit)?;
    require(outcome != "conflicts")?;
    stage.verify()
}

fn execute(args: &[String], bounds: &Bounds) -> io::Result<()> {
    let [ext, path, publisher, separator, command @ ..] = args else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let suffix = suffix(ext)?;
    require(
        separator == "--"
            && !command.is_empty()
            && [path, publisher, &command[0]]
                .iter()
                .all(|arg| Path::new(arg).is_absolute()),
    )?;
    bounds.check()?;
    let lock = Lock::take(Path::new(path))?;
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut stage = Stage::read(input, bounds)?;
    transfer(&mut stage, suffix, command, &lock, bounds)?;
    drop(stage);

    // A verified skip must retry publication after an earlier lost refresh.
    lock.verify()?;
    let mut command = Command::new(publisher);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let publish = Bounds {
        end: bounds.end.min(Instant::now() + PUBLISH),
        ..*bounds
    };
    Job::start(&mut command, &publish)?.finish(&publish)?;
    lock.verify()?;
    publish.check()
}

pub fn run(args: &[String]) -> crate::Result<()> {
    const FAILED: &str = "import_unconfirmed";
    let bounds = Bounds::new();
    // An orphaned launcher can exec after the desktop has already exited.
    // Require its exact decimal PID before taking a lock or reading stdin.
    // Bounds::check keeps checking that same parent for the entire job.
    if let Some(expected) = std::env::var_os("MPX_IMPORT_PARENT") {
        if bounds.parent <= 1 || expected != bounds.parent.to_string().as_str() {
            return Err(FAILED);
        }
    }
    // This CLI action owns the process through exit. Children reset caught
    // signals on exec and inherit the private file creation mask.
    // SAFETY: single-threaded CLI initialization, permanent C-ABI handler
    // whose only action is a lock-free atomic store.
    unsafe {
        umask(0o077);
        for sig in [1, 2, 15] {
            if signal(sig, cancel as *const () as usize) == usize::MAX {
                return Err(FAILED);
            }
        }
    }
    execute(args, &bounds).map_err(|_| FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe_pair() -> (File, File) {
        extern "C" {
            fn pipe(fds: *mut i32) -> i32;
        }
        let mut fds = [-1; 2];
        // SAFETY: pipe fills exactly two slots on success. Each returned
        // descriptor is owned by one File for the remainder of the test.
        unsafe {
            assert_eq!(pipe(fds.as_mut_ptr()), 0);
            (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1]))
        }
    }

    #[test]
    fn failed_scratch_reader_removes_only_our_empty_file() {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir().join(storage::nonce().unwrap());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&base)
            .unwrap();
        let dir = File::open(&base).unwrap();
        let path = base.join("stage");
        let failed = |writer: &File| {
            let err =
                detach_scratch(&dir, c"stage", writer, Err(ErrorKind::Other.into())).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Other);
        };
        let writer = File::create_new(&path).unwrap();
        failed(&writer);
        assert_eq!(writer.metadata().unwrap().nlink(), 0);
        assert!(!path.exists());

        let mut writer = File::create_new(&path).unwrap();
        let moved = base.join("moved");
        std::fs::rename(&path, &moved).unwrap();
        let other = File::create_new(&path).unwrap();
        failed(&writer);
        assert_eq!(other.metadata().unwrap().nlink(), 1);
        assert_eq!(writer.metadata().unwrap().nlink(), 1);
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(moved, &path).unwrap();
        writer.write_all(b"keep").unwrap();
        failed(&writer);
        assert_eq!(std::fs::read(&path).unwrap(), b"keep");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(base).unwrap();
    }

    #[test]
    fn anonymous_stage_detects_change() {
        let (mut input, _) = scratch().unwrap();
        input.write_all(b"fixture").unwrap();
        input.rewind().unwrap();
        let mut stage = Stage::read(input, &Bounds::new()).unwrap();
        stage.verify().unwrap();
        assert_eq!(stage.digest, crate::codec::sha256(b"fixture"));
        assert!(stage.file.set_len(1).is_err());
        stage.file = scratch().unwrap().1;
        assert!(stage.verify().is_err());
    }

    #[test]
    fn lost_lock_stops_pending_commit_and_retries() {
        struct Retry<'a> {
            pipe: File,
            path: &'a Path,
            polling: Option<std::sync::mpsc::Sender<()>>,
            first: Option<io::Result<usize>>,
        }
        impl AsRawFd for Retry<'_> {
            fn as_raw_fd(&self) -> RawFd {
                if let Some(start) = &self.polling {
                    start.send(()).unwrap();
                }
                self.pipe.as_raw_fd()
            }
        }
        impl Write for Retry<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                let result = self.first.take().expect("write under a lost lock");
                assert_eq!(data, b"\"commit\"\n");
                std::fs::remove_file(self.path)?;
                File::create_new(self.path)?;
                result
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let bounds = Bounds {
            idle: Duration::from_secs(5),
            ..Bounds::new()
        };
        let (mut input, _) = scratch().unwrap();
        input.write_all(b"fixture").unwrap();
        input.rewind().unwrap();
        let stage = Stage::read(input, &bounds).unwrap();
        let dir = std::env::temp_dir().join(storage::nonce().unwrap());
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("lock");
        // Fill a real pipe. Only release capacity after the sender requests
        // its poll descriptor and the lock has been replaced. No sleeps.
        let lock = Lock::take(&path).unwrap();
        let (mut reader, mut pipe) = pipe_pair();
        nonblocking(pipe.as_raw_fd()).unwrap();
        let mut filled = 0;
        let block = vec![0; BLOCK];
        for bytes in [&block[..], &block[..1]] {
            loop {
                match pipe.write(bytes) {
                    Ok(n) if n > 0 => filled += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    other => panic!("unexpected pipe result: {other:?}"),
                }
            }
        }
        let (start, polling) = std::sync::mpsc::channel();
        let replace = path.clone();
        let drain = std::thread::spawn(move || {
            polling.recv_timeout(Duration::from_secs(5)).unwrap();
            std::fs::remove_file(&replace).unwrap();
            File::create_new(replace).unwrap();
            reader.read_exact(&mut vec![0; filled]).unwrap();
            reader
        });
        let mut out = Retry {
            pipe,
            path: &path,
            polling: Some(start),
            first: None,
        };
        let err = commit(&mut out, &stage, &lock, &bounds).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        drop(out);
        drop(drain.join().unwrap());
        drop(lock);

        // A retryable or short write must pass the same check again.
        for result in [
            Err(ErrorKind::WouldBlock.into()),
            Err(ErrorKind::Interrupted.into()),
            Ok(1),
        ] {
            let lock = Lock::take(&path).unwrap();
            let (_reader, pipe) = pipe_pair();
            let mut out = Retry {
                pipe,
                path: &path,
                polling: None,
                first: Some(result),
            };
            let err = commit(&mut out, &stage, &lock, &bounds).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidData);
            assert!(out.first.is_none());
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn timeouts_bound_idle_receiver_and_full_output() {
        let bounds = Bounds {
            idle: Duration::from_millis(50),
            ..Bounds::new()
        };
        let (mut input, _output) = pipe_pair();
        nonblocking(input.as_raw_fd()).unwrap();
        let err = bounds
            .progress(input.as_raw_fd(), READ, || input.read(&mut [0]))
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);

        let (_reader, mut writer) = pipe_pair();
        nonblocking(writer.as_raw_fd()).unwrap();
        let block = vec![1; BLOCK];
        loop {
            match bounds.progress(writer.as_raw_fd(), WRITE, || writer.write(&block)) {
                Ok(n) => assert!(n > 0),
                Err(e) => {
                    assert_eq!(e.kind(), ErrorKind::TimedOut);
                    break;
                }
            }
        }
    }
}
