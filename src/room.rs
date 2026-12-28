//! The shared transport is independent of the catalog writer. Keep the lock
//! inode stable across replacements of the JSON file, including during import.
use crate::json::{self, object, Value};
use crate::Result;
use std::collections::BTreeSet;
#[cfg(unix)]
use std::ffi::{c_char, c_int};
use std::ffi::{CStr, CString};
use std::fs::File;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_QUEUE: usize = 500;
const MAX_BYTES: u64 = 65536;
const LEASE_SECONDS: f64 = 15.0;
const HEARTBEAT_SECONDS: f64 = 3.0;
const IO: &str = "unavailable";
const DATA: &CStr = c"room.json";
const LOCK: &CStr = c"room.lock";

// Rust 1.84 lacks File::lock and descriptor-relative open/rename. The flags
// below come from the target's fcntl.h. Linux ARM uses its own flag layout.
#[cfg(target_os = "macos")]
const NOFOLLOW: c_int = 0x100;
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const NOFOLLOW: c_int = 0o100000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const NOFOLLOW: c_int = 0o400000;

#[cfg(target_os = "macos")]
const DIRECTORY: c_int = 0x100000;
#[cfg(target_os = "linux")]
const DIRECTORY: c_int = NOFOLLOW >> 1; // 0o40000 on ARM, 0o200000 on x86
#[cfg(target_os = "macos")]
const FLAGS: c_int = NOFOLLOW | 0x01000000 | 4; // CLOEXEC | NONBLOCK
#[cfg(target_os = "linux")]
const FLAGS: c_int = NOFOLLOW | 0o2000000 | 0o4000;
#[cfg(target_os = "macos")]
const CREATE: c_int = 2 | 0x200; // RDWR | CREAT
#[cfg(target_os = "linux")]
const CREATE: c_int = 2 | 0o100;
#[cfg(target_os = "macos")]
const EXCL: c_int = 0x800;
#[cfg(target_os = "linux")]
const EXCL: c_int = 0o200;

#[cfg(unix)]
extern "C" {
    fn geteuid() -> u32;
    fn getegid() -> u32;
    fn flock(fd: c_int, operation: c_int) -> c_int;
    fn openat(dir: c_int, file: *const c_char, flags: c_int, ...) -> c_int;
    fn renameat(dir: c_int, from: *const c_char, dest: c_int, to: *const c_char) -> c_int;
    #[cfg(all(
        target_os = "linux",
        target_env = "musl",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    fn syscall(number: std::ffi::c_long, ...) -> std::ffi::c_long;
    #[cfg(not(all(
        target_os = "linux",
        target_env = "musl",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )))]
    #[cfg_attr(target_os = "linux", link_name = "renameat2")]
    #[cfg_attr(target_os = "macos", link_name = "renameatx_np")]
    fn rename_exclusive(
        dir: c_int,
        from: *const c_char,
        dest: c_int,
        to: *const c_char,
        flags: u32,
    ) -> c_int;
    fn unlinkat(dir: c_int, file: *const c_char, flags: c_int) -> c_int;
}

// A link followed by unlink has a crash window with two names for a private
// file. Both supported kernels have a single-operation no-replace rename.
#[cfg(unix)]
fn install(dir: &File, from: &CStr, to: &CStr) -> Result<()> {
    #[cfg(target_os = "linux")]
    const EXCLUSIVE: u32 = 1; // RENAME_NOREPLACE
    #[cfg(target_os = "macos")]
    const EXCLUSIVE: u32 = 4; // RENAME_EXCL
    let fd = dir.as_raw_fd();
    // SAFETY: both NUL-terminated basenames and the pinned directory are
    // borrowed for the entire call. Neither descriptor ownership nor lifetime changes.
    #[cfg(all(
        target_os = "linux",
        target_env = "musl",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    let rc = unsafe {
        // Rust's bundled musl does not expose renameat2. Keep atomic
        // no-replace semantics using each supported 64-bit Linux ABI.
        #[cfg(target_arch = "aarch64")]
        const SYS_RENAMEAT2: std::ffi::c_long = 276; // Linux generic syscall table
        #[cfg(target_arch = "x86_64")]
        const SYS_RENAMEAT2: std::ffi::c_long = 316; // x86 syscall_64.tbl
        syscall(
            SYS_RENAMEAT2,
            i64::from(fd),
            from.as_ptr(),
            i64::from(fd),
            to.as_ptr(),
            i64::from(EXCLUSIVE),
        )
    };
    #[cfg(not(all(
        target_os = "linux",
        target_env = "musl",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )))]
    let rc = unsafe { rename_exclusive(fd, from.as_ptr(), fd, to.as_ptr(), EXCLUSIVE) };
    if rc != 0 {
        return Err(
            if io::Error::last_os_error().kind() == io::ErrorKind::AlreadyExists {
                "changed"
            } else {
                IO
            },
        );
    }
    dir.sync_all().map_err(|_| IO)
}

#[cfg(unix)]
fn private_file(dir: &File, name: &CStr, flags: c_int) -> io::Result<File> {
    // SAFETY: the borrowed directory and NUL-terminated basename remain live.
    // Mode is promoted to int in openat's variadic argument on Darwin.
    let fd = unsafe {
        openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            FLAGS | flags,
            0o600 as c_int,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returns a new owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    let m = file.metadata()?;
    if !m.is_file()
        || m.mode() & 0o7777 != 0o600
        || m.nlink() != 1
        || m.uid() != unsafe { geteuid() }
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

#[cfg(windows)]
fn private_file(dir: &File, name: &CStr, _: i32) -> io::Result<File> {
    crate::storage::private_leaf(dir, name.to_str().map_err(|_| io::ErrorKind::InvalidInput)?)
        .map_err(|e| {
            if e == "missing" {
                io::ErrorKind::NotFound.into()
            } else {
                io::Error::other(IO)
            }
        })
}

#[cfg(windows)]
fn install(dir: &File, from: &CStr, to: &CStr) -> Result<()> {
    crate::storage::install(
        dir,
        from.to_str().map_err(|_| IO)?,
        to.to_str().map_err(|_| IO)?,
    )
}

struct Store {
    dir: File,
    _lock: File,
}

#[cfg(windows)]
impl Store {
    fn lock(dir: &Path) -> Result<Self> {
        Self::lock_open(crate::storage::state_fd(dir)?)
    }
    fn lock_open(dir: File) -> Result<Self> {
        let start = Instant::now();
        loop {
            match crate::storage::lock_file(&dir, LOCK.to_str().map_err(|_| IO)?) {
                Ok(lock) => return Ok(Self { dir, _lock: lock }),
                Err("busy") if start.elapsed() < Duration::from_secs(4) => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => return Err(IO),
            }
        }
    }
    fn save(&self, room: &Room, target: &CStr, create_only: bool) -> Result<()> {
        let bytes = room.value(true).stringify();
        if bytes.len() as u64 > MAX_BYTES {
            return Err("range");
        }
        crate::storage::write_at(
            &self.dir,
            target.to_str().map_err(|_| IO)?,
            !create_only,
            |file| file.write_all(bytes.as_bytes()).map_err(|_| IO),
            |_| Ok(()),
        )
    }
}

impl Store {
    #[cfg(unix)]
    fn lock(dir: &Path) -> Result<Self> {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS | DIRECTORY)
            .open(dir.components().as_path())
            .map_err(|_| IO)?;
        Self::lock_open(dir)
    }

    #[cfg(unix)]
    fn lock_open(dir: File) -> Result<Self> {
        let m = dir.metadata().map_err(|_| IO)?;
        let private = m.mode() & 0o077 == 0;
        let volume = m.mode() & 0o7777 == 0o2770 && m.gid() == unsafe { getegid() };
        if !m.is_dir() || !(private || volume) || m.uid() != unsafe { geteuid() } {
            return Err(IO);
        }
        let start = Instant::now();
        let lock = loop {
            match private_file(&dir, LOCK, CREATE) {
                Ok(file) => break file,
                // A concurrent first open can race creation of the lock.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::Interrupted
                    ) && start.elapsed() < Duration::from_secs(4) =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Err(IO),
            }
        };
        // LOCK_EX | LOCK_NB. Closing this independent descriptor releases the
        // lock on all paths, including failures and process termination.
        while unsafe { flock(lock.as_raw_fd(), 2 | 4) } != 0 {
            let error = io::Error::last_os_error();
            if !matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) || start.elapsed() >= Duration::from_secs(4)
            {
                return Err(IO);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if lock.metadata().map_err(|_| IO)?.nlink() != 1 {
            return Err(IO);
        }
        Ok(Self { dir, _lock: lock })
    }

    fn load(dir: &File) -> Result<Option<Room>> {
        let file = match private_file(dir, DATA, 0) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Only catalogs predating the two-file transaction may
                // create a room lazily on the first transport request.
                return match private_file(dir, c".mpx-rust-initialized", 0) {
                    Ok(marker) if marker.metadata().map_err(|_| IO)?.len() == 0 => Ok(None),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                    _ => Err("changed"),
                };
            }
            Err(_) => return Err(IO),
        };
        let mut data = String::new();
        file.take(MAX_BYTES + 1)
            .read_to_string(&mut data)
            .map_err(|_| IO)?;
        if data.len() as u64 > MAX_BYTES {
            return Err(IO);
        }
        let state = json::parse(&data).map_err(|_| IO)?;
        Room::decode(&state).map(Some).map_err(|_| IO)
    }

    #[cfg(unix)]
    fn save(&self, room: &Room, target: &CStr, create_only: bool) -> Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| IO)?
            .as_nanos();
        let tmp = CString::new(format!(".room-{}-{stamp}", std::process::id())).map_err(|_| IO)?;
        let mut file = private_file(&self.dir, &tmp, CREATE | EXCL).map_err(|_| IO)?;
        let dir = self.dir.as_raw_fd();
        let publish = (|| {
            let bytes = room.value(true).stringify();
            if bytes.len() as u64 > MAX_BYTES {
                return Err("range");
            }
            file.write_all(bytes.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|_| IO)?;
            if create_only {
                return install(&self.dir, &tmp, target);
            }
            if unsafe { renameat(dir, tmp.as_ptr(), dir, target.as_ptr()) } != 0 {
                return Err(IO);
            }
            self.dir.sync_all().map_err(|_| IO)
        })();
        if publish.is_err() {
            // The rename can have succeeded even if the directory sync failed.
            unsafe {
                unlinkat(dir, tmp.as_ptr(), 0);
            }
        }
        publish
    }
}

#[derive(Clone, Default)]
struct Room {
    rev: u64,
    track: Option<String>,
    playing: bool,
    queue: Vec<String>,
    owner: Option<String>,
    occurrence: u64,
    playlist: Option<bool>,
    heartbeat: Option<f64>,
    cursor: Option<Cursor>,
}

// The revision serializes commands. Reports use a separate per-occurrence
// counter so they cannot invalidate queue edits. Keep the most recent seek
// revision through intervening commands and missed polls.
#[derive(Clone, Copy, Default)]
struct Cursor {
    ms: u32,
    seq: u64,
    seek_rev: u64,
}

const MAX_SEQUENCE: u64 = (1 << 53) - 1;

fn position_ms(value: &Value) -> Result<u32> {
    let ms = value
        .get("position_ms")
        .and_then(integer)
        .ok_or("invalid")?;
    u32::try_from(ms).map_err(|_| "range")
}

fn id(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| {
            (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or("invalid")
}

fn integer(value: &Value) -> Option<u64> {
    // A JSON integer token of -0 was also zero in the legacy protocol.
    match value {
        Value::Num(n) if n == "-0" => Some(0),
        _ => value.as_u64(),
    }
}

fn ids(value: &Value) -> Result<Vec<String>> {
    let items = value
        .as_array()
        .filter(|a| a.len() <= MAX_QUEUE)
        .ok_or("invalid")?;
    items.iter().map(|v| id(v).map(str::to_owned)).collect()
}

impl Room {
    fn decode(value: &Value) -> Result<Self> {
        let optional_id = |key| match value.get(key) {
            Some(Value::Null) => Ok(None),
            Some(v) => id(v).map(|s| Some(s.to_owned())),
            None => Err("invalid"),
        };
        let heartbeat = match value.get("heartbeat") {
            Some(Value::Num(n)) => Some(
                n.parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("invalid")?,
            ),
            None => None,
            _ => return Err("invalid"),
        };
        let cursor = match (
            value.get("position_ms"),
            value.get("position_seq"),
            value.get("seek_rev"),
        ) {
            (None, None, None) => None,
            (Some(_), Some(seq), Some(seek)) => Some(Cursor {
                ms: position_ms(value)?,
                seq: integer(seq)
                    .filter(|n| (1..=MAX_SEQUENCE).contains(n))
                    .ok_or("invalid")?,
                seek_rev: integer(seek).ok_or("invalid")?,
            }),
            _ => return Err("invalid"),
        };
        let room = Self {
            rev: value.get("rev").and_then(integer).ok_or("invalid")?,
            track: optional_id("track")?,
            playing: value
                .get("playing")
                .and_then(Value::as_bool)
                .ok_or("invalid")?,
            queue: ids(value.get("queue").ok_or("invalid")?)?,
            owner: optional_id("owner")?,
            occurrence: value
                .get("occurrence")
                .map_or(Ok(0), |v| integer(v).ok_or("invalid"))?,
            playlist: value
                .get("playlist")
                .map(|v| v.as_bool().ok_or("invalid"))
                .transpose()?,
            heartbeat,
            cursor,
        };
        if room.track.is_none() && (room.playing || room.owner.is_some() || room.cursor.is_some())
            || room.cursor.is_some_and(|c| c.seek_rev > room.rev)
        {
            return Err("invalid");
        }
        Ok(room)
    }

    fn value(&self, private: bool) -> Value {
        let mut out = object([
            ("rev", self.rev.into()),
            (
                "track",
                self.track.as_deref().map_or(Value::Null, Value::from),
            ),
            ("playing", self.playing.into()),
            (
                "queue",
                Value::Array(self.queue.iter().map(|s| Value::from(s.as_str())).collect()),
            ),
            (
                "owner",
                self.owner.as_deref().map_or(Value::Null, Value::from),
            ),
            ("occurrence", self.occurrence.into()),
        ]);
        if let Value::Object(map) = &mut out {
            if let Some(cursor) = self.cursor {
                map.insert("position_ms".into(), cursor.ms.into());
                map.insert("position_seq".into(), cursor.seq.into());
                map.insert("seek_rev".into(), cursor.seek_rev.into());
            }
            if let Some(playlist) = self.playlist {
                map.insert("playlist".into(), playlist.into());
            }
            if let Some(time) = self.heartbeat.filter(|_| private) {
                map.insert("heartbeat".into(), time.into());
            }
        }
        out
    }

    fn advance_rev(&mut self) -> Result<()> {
        self.rev = self.rev.checked_add(1).ok_or("range")?;
        Ok(())
    }

    fn lease(&mut self, client: Option<&str>, now: f64) -> Result<bool> {
        let Some(owner) = self.owner.as_deref() else {
            return Ok(false);
        };
        let age = now - self.heartbeat.unwrap_or(0.0);
        if !(0.0..LEASE_SECONDS).contains(&age) {
            self.advance_rev()?;
            self.owner = None;
            self.playing = false;
        } else if client != Some(owner) || age < HEARTBEAT_SECONDS {
            return Ok(false);
        }
        self.heartbeat = Some(now);
        Ok(true)
    }

    fn start(&mut self, track: String) -> Result<()> {
        self.occurrence = self.occurrence.checked_add(1).ok_or("range")?;
        self.cursor = None;
        self.track = Some(track);
        self.playing = true;
        Ok(())
    }

    fn control(
        &mut self,
        req: &Value,
        client: &str,
        now: f64,
        available: impl Fn(&str) -> bool,
    ) -> Result<()> {
        let field = |key| req.get(key).ok_or("invalid");
        let action = field("action")?.as_str().ok_or("invalid")?;
        // Both transaction paths checked the revision under the room lock.
        // A remote pause is allowed, but only the owner may give up its lease.
        if action == "leave" && self.owner.as_deref() != Some(client) {
            return Err("changed");
        }
        if matches!(action, "take" | "leave")
            && (req.get("track").is_some() || req.get("occurrence").is_some())
            && (self.track.as_deref() != Some(id(field("track")?)?)
                || integer(field("occurrence")?) != Some(self.occurrence))
        {
            return Err("changed");
        }
        // Explicit seeks are transport commands from either controller.
        // A final checkpoint cannot roll back progress reported at this rev.
        let stopping = matches!(action, "pause" | "leave");
        if matches!(action, "position" | "seek") || (stopping && req.get("position_ms").is_some()) {
            let track = id(field("track")?)?;
            if self.track.as_deref() != Some(track)
                || integer(field("occurrence")?) != Some(self.occurrence)
            {
                return Err("changed");
            }
            let mut cursor = self.cursor.unwrap_or_default();
            let ms = position_ms(req)?;
            if action == "seek" {
                cursor.seek_rev = self.rev.checked_add(1).ok_or("range")?;
            } else {
                if self.owner.as_deref() != Some(client) || !self.playing {
                    return Err("changed");
                }
                if action == "position"
                    && (integer(field("position_seq")?) != Some(cursor.seq) || ms <= cursor.ms)
                {
                    return Err("changed");
                }
            }
            if !stopping && !available(track) {
                return Err("missing");
            }
            if !stopping || ms > cursor.ms {
                cursor.seq = cursor
                    .seq
                    .checked_add(1)
                    .filter(|n| *n <= MAX_SEQUENCE)
                    .ok_or("range")?;
                cursor.ms = ms;
                self.cursor = Some(cursor);
            }
            if action == "position" {
                self.heartbeat = Some(now);
                return Ok(());
            }
        }
        let track = || {
            let item = id(field("track")?)?;
            if !available(item) {
                return Err("missing");
            }
            Ok(item.to_owned())
        };
        // A rescan can remove the current recording. Pausing, leaving and Next
        // still work, but nobody can start or take over what cannot be read.
        if matches!(action, "play" | "take")
            && self.track.as_deref().is_some_and(|item| !available(item))
        {
            return Err("missing");
        }
        match action {
            "select" | "sequence" => {
                let here = req
                    .get("here")
                    .map_or(Ok(false), |v| v.as_bool().ok_or("invalid"))?;
                let first = if action == "sequence" {
                    let mut items = ids(field("tracks")?)?;
                    if items.is_empty() {
                        return Err("invalid");
                    }
                    let mut seen = BTreeSet::new();
                    for item in &items {
                        if seen.insert(item) && !available(item) {
                            return Err("missing");
                        }
                    }
                    self.playlist = Some(true);
                    let first = items.remove(0);
                    self.queue = items;
                    first
                } else {
                    self.playlist = None;
                    track()?
                };
                self.start(first)?;
                if here {
                    self.owner = Some(client.to_owned());
                }
            }
            "enqueue" | "prepend" => {
                if self.queue.len() >= MAX_QUEUE {
                    return Err("invalid");
                }
                let index = if action == "prepend" {
                    0
                } else {
                    self.queue.len()
                };
                self.queue.insert(index, track()?);
            }
            "move" | "remove" => {
                let position = |key| {
                    integer(field(key)?)
                        .filter(|&i| i < self.queue.len() as u64)
                        .map(|i| i as usize)
                        .ok_or("invalid")
                };
                let index = position("index")?;
                if action == "move" {
                    let to = position("to")?;
                    let item = self.queue.remove(index);
                    self.queue.insert(to, item);
                } else {
                    self.queue.remove(index);
                }
            }
            "next" => {
                if let Some(index) = self.queue.iter().position(|item| available(item)) {
                    let item = self.queue.drain(..=index).next_back().ok_or("invalid")?;
                    self.start(item)?;
                } else {
                    self.queue.clear();
                    self.playing = false;
                    self.cursor = None;
                }
            }
            "clear" => self.queue.clear(),
            "seek" => {}
            "take" if self.track.is_some() => self.owner = Some(client.to_owned()),
            "leave" => {
                self.playing = false;
                self.owner = None;
                self.heartbeat = None;
            }
            "play" | "pause" if self.track.is_some() => self.playing = action == "play",
            _ => return Err("invalid"),
        }
        if action != "seek" && self.playing && self.owner.is_none() {
            self.owner = Some(client.to_owned());
        }
        if self.owner.as_deref() == Some(client) {
            self.heartbeat = Some(now);
        }
        self.advance_rev()
    }
}

/// Serialize catalog publication and bootstrap with ordinary room requests.
pub(crate) struct Initialization(Store);

impl Initialization {
    pub(crate) fn lock(dir: &Path) -> Result<Self> {
        Store::lock(dir).map(Self)
    }

    pub(crate) fn lock_parent(parent: &File) -> Result<Self> {
        Store::lock_open(parent.try_clone().map_err(|_| IO)?).map(Self)
    }

    pub(crate) fn stage(&self, target: &str, state: Option<&Value>) -> Result<()> {
        let room = state.map(Room::decode).transpose()?.unwrap_or_default();
        let name = basename(target)?;
        // A preparing transaction may already have finished this step. Accept
        // only the exact canonical private state, including lease and counters.
        match private_file(&self.0.dir, &name, 0) {
            Ok(file) => {
                let mut data = Vec::new();
                file.take(MAX_BYTES + 1)
                    .read_to_end(&mut data)
                    .map_err(|_| IO)?;
                if data != room.value(true).stringify().as_bytes() {
                    return Err("changed");
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.0.save(&room, &name, true),
            Err(_) => Err(IO),
        }
    }

    pub(crate) fn publish(&self, from: &str, to: &str) -> Result<()> {
        install(&self.0.dir, &basename(from)?, &basename(to)?)
    }
}

fn basename(name: &str) -> Result<CString> {
    if name.contains('/') || matches!(name, "" | "." | "..") {
        return Err("invalid");
    }
    CString::new(name).map_err(|_| "invalid")
}

/// Room snapshots are atomically replaced. Inspect a pinned snapshot without
/// creating a lock or room, refreshing a heartbeat, or expiring a stale lease.
#[cfg(unix)]
pub(crate) fn validate(dir: &Path) -> Result<()> {
    let dir = crate::storage::state_fd(dir)?;
    match private_file(&dir, LOCK, 0) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(IO),
    }
    Store::load(&dir).map(drop)
}

pub fn request(
    dir: &Path,
    req: &Value,
    catalog: &str,
    available: impl Fn(&str) -> bool,
) -> Result<Value> {
    transact(dir, req, catalog, available, || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .map_err(|_| IO)
    })
}

// The proxy's workers share a process. Pin the directory so inode reuse
// cannot attach a replacement library to a previous library's queue.
const MAX_SLOTS: u64 = 8;
const MAX_SESSIONS: usize = 32;
static SESSIONS: Mutex<Vec<Session>> = Mutex::new(Vec::new());

struct Session {
    _dir: File,
    library: String,
    slot: u64,
    generation: String,
    room: Room,
}

impl Session {
    fn revision(&self) -> String {
        format!("{}.{}", self.generation, self.room.rev)
    }

    fn apply(
        &mut self,
        req: &Value,
        command: Option<&str>,
        now: f64,
        available: impl Fn(&str) -> bool,
    ) -> Result<Value> {
        // Keep lease expiry even when the pending edit loses its revision.
        let poller = req
            .get("client")
            .and_then(Value::as_str)
            .filter(|_| command.is_none());
        self.room.lease(poller, now)?;
        if let Some(client) = command {
            if req.get("session_rev").and_then(Value::as_str) != Some(self.revision().as_str()) {
                return Err("changed");
            }
            let mut next = self.room.clone();
            next.control(req, client, now, available)?;
            self.room = next;
        }
        let mut reply = self.room.value(false);
        if let Value::Object(fields) = &mut reply {
            fields.insert("session".into(), self.slot.into());
            fields.insert("session_rev".into(), self.revision().into());
        }
        Ok(reply)
    }
}

pub(crate) fn session_slot(req: &Value, op: &str) -> Result<Option<u64>> {
    if ["session_id", "sessionId", "sessionRev"]
        .iter()
        .any(|key| req.get(key).is_some())
    {
        return Err("invalid");
    }
    let revision = req.get("session_rev");
    let Some(slot) = req.get("session") else {
        return if revision.is_none() {
            Ok(None)
        } else {
            Err("invalid")
        };
    };
    // A legacy server ignores extra fields. Omit its required control
    // revision so even a reconnect to an older server cannot edit room.json.
    if req.get("rev").is_some() {
        return Err("invalid");
    }
    match op {
        "state" if revision.is_none() => {
            if let Some(client) = req.get("client") {
                id(client)?;
            }
        }
        "control"
            if revision
                .and_then(Value::as_str)
                .is_some_and(|s| (1..=53).contains(&s.len())) => {}
        _ => return Err("invalid"),
    }
    slot.as_u64()
        .filter(|s| (1..=MAX_SLOTS).contains(s))
        .map(Some)
        .ok_or("invalid")
}

fn transact(
    dir: &Path,
    req: &Value,
    catalog: &str,
    available: impl Fn(&str) -> bool,
    clock: impl FnOnce() -> Result<f64>,
) -> Result<Value> {
    let op = req.get("op").and_then(Value::as_str).ok_or("invalid")?;
    let slot = session_slot(req, op)?;
    let command = match op {
        "state" => None,
        "control" if req.get("action").is_some() => {
            Some(id(req.get("client").ok_or("invalid")?)?)
        }
        _ => return Err("invalid"),
    };
    let store = Store::lock(dir)?;
    // Even if a reader obtained the catalog file during the last rename,
    // it cannot initialize, advance or expire the room before commit.
    match private_file(&store.dir, c".mpx-bootstrap", 0) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err("changed"),
    }
    // A scan may have committed while this request waited. Reject the old
    // selection before changing either queue, including leases and revisions.
    crate::storage::check_catalog(&store.dir, catalog)?;
    let saved = Store::load(&store.dir)?;
    if let Some(slot) = slot {
        let library = crate::storage::file_id(&store.dir)?;
        // Lock order is always room.lock then SESSIONS. No session files.
        let mut sessions = SESSIONS.lock().map_err(|_| IO)?;
        let now = clock()?;
        let session = match sessions
            .iter_mut()
            .find(|s| s.library == library && s.slot == slot)
        {
            Some(session) => session,
            None if command.is_some() => return Err("changed"),
            None => {
                if sessions.len() >= MAX_SESSIONS {
                    return Err("busy");
                }
                sessions.push(Session {
                    _dir: store.dir.try_clone().map_err(|_| IO)?,
                    library,
                    slot,
                    generation: crate::storage::nonce()?,
                    room: Room::default(),
                });
                sessions.last_mut().ok_or(IO)?
            }
        };
        return session.apply(req, command, now, available);
    }
    let new = saved.is_none();
    let mut room = saved.unwrap_or_default();
    // Read the clock under lock: a waiting process must not appear to predate
    // the heartbeat just written by another process.
    let now = clock()?;
    let poller = req
        .get("client")
        .and_then(Value::as_str)
        .filter(|_| command.is_none());
    if room.lease(poller, now)? || (new && command.is_none()) {
        // An expired lease stays expired even if a command is stale or invalid.
        store.save(&room, DATA, new)?;
    }
    if let Some(client) = command {
        if integer(req.get("rev").ok_or("invalid")?) != Some(room.rev) {
            return Err("changed");
        }
        room.control(req, client, now, available)?;
        store.save(&room, DATA, new)?;
    }
    Ok(room.value(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);

    fn import(dir: &Path, state: &Value) -> Result<()> {
        let room = Room::decode(state)?;
        Store::lock(dir)?.save(&room, DATA, true)
    }

    impl Fixture {
        fn empty() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "mpx-room-{}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }

        fn new() -> Self {
            let dir = Self::empty();
            crate::storage::store(&dir.0.join("library.mpx"), b"fixture").unwrap();
            dir
        }

        fn stamp(&self) -> String {
            crate::storage::signature(&self.0.join("library.mpx").metadata().unwrap())
        }

        fn assert_files(&self) {
            let mut names: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|item| item.unwrap().file_name())
                .collect();
            names.sort();
            assert_eq!(names, ["library.mpx", "room.json", "room.lock"]);
        }

        fn run(&self, now: f64, req: Value) -> Result<Value> {
            transact(&self.0, &req, &self.stamp(), |s| s != "absent", || Ok(now))
        }

        fn state(&self, now: f64, client: &str) -> Value {
            let req = object([("op", "state".into()), ("client", client.into())]);
            let state = self.run(now, req).unwrap();
            assert!(state.get("heartbeat").is_none());
            state
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn command<const N: usize>(
        rev: u64,
        client: &str,
        action: &str,
        fields: [(&str, Value); N],
    ) -> Value {
        let mut req = object([
            ("op", "control".into()),
            ("rev", rev.into()),
            ("client", client.into()),
            ("action", action.into()),
        ]);
        if let Value::Object(map) = &mut req {
            map.extend(fields.into_iter().map(|(k, v)| (k.to_owned(), v)));
        }
        req
    }

    fn queue(items: &[&str]) -> Value {
        Value::Array(items.iter().copied().map(Value::from).collect())
    }

    fn scoped(slot: u64, state: Option<&Value>, mut req: Value) -> Value {
        if let Value::Object(fields) = &mut req {
            fields.insert("session".into(), slot.into());
            if let Some(state) = state {
                fields.remove("rev");
                fields.insert(
                    "session_rev".into(),
                    state.get("session_rev").unwrap().clone(),
                );
            }
        }
        req
    }

    fn poll(slot: u64) -> Value {
        scoped(slot, None, object([("op", "state".into())]))
    }

    fn at_revision(state: &Value, mut req: Value) -> Value {
        if let Some(slot) = state.get("session") {
            return scoped(slot.as_u64().unwrap(), Some(state), req);
        }
        if let Value::Object(fields) = &mut req {
            fields.insert("rev".into(), state.get("rev").unwrap().clone());
        }
        req
    }

    #[test]
    fn leave_and_return_immediately_to_either_room() {
        let dir = Fixture::new();
        // Same clock throughout. No expiry or takeover can mask a stale owner.
        let run = |state: &Value, req| dir.run(10., at_revision(state, req)).unwrap();
        let start = |state: &Value, client| {
            run(
                state,
                command(0, client, "sequence", [("tracks", queue(&["a", "b", "b"]))]),
            )
        };
        let a = start(&dir.state(10., "first"), "first");
        let checkpoint = command(
            0,
            "first",
            "leave",
            [
                ("track", "a".into()),
                ("occurrence", 1u64.into()),
                ("position_ms", 4200u64.into()),
            ],
        );
        let left = run(&a, checkpoint);
        assert_eq!(left.get("owner"), Some(&Value::Null));
        assert_eq!(left.get("playing"), Some(&false.into()));
        assert_eq!(left.get("rev"), Some(&2u64.into()));
        let disk = json::parse(&fs::read_to_string(dir.0.join("room.json")).unwrap()).unwrap();
        assert_eq!(disk, left);
        let b = start(&dir.run(10., poll(1)).unwrap(), "second");
        let paused = run(&b, command(0, "second", "pause", []));
        let departed = run(&paused, command(0, "second", "leave", []));
        assert_eq!(departed.get("owner"), Some(&Value::Null));
        let back = run(&dir.state(10., "first"), command(0, "third", "play", []));
        assert_eq!(back.get("owner"), Some(&"third".into()));
        assert_eq!(back.get("playing"), Some(&true.into()));
        assert_eq!(back.get("position_ms"), Some(&4200u64.into()));
        assert_eq!(back.get("queue"), Some(&queue(&["b", "b"])));
        assert_eq!(back.get("occurrence"), a.get("occurrence"));
        assert_eq!(dir.run(10., poll(1)).unwrap(), departed);
        run(&back, command(0, "third", "leave", []));
        let resumed = run(&departed, command(0, "fourth", "play", []));
        assert_eq!(resumed.get("owner"), Some(&"fourth".into()));
        assert_eq!(resumed.get("playing"), Some(&true.into()));
        assert_eq!(resumed.get("queue"), b.get("queue"));
    }

    #[test]
    fn leave_rejects_foreign_stale_and_wrong_occurrence() {
        let dir = Fixture::new();
        for probe in [object([("op", "state".into())]), poll(2)] {
            let initial = dir.run(1., probe.clone()).unwrap();
            let run = |state: &Value, req| dir.run(2., at_revision(state, req));
            let live = run(
                &initial,
                command(0, "owner", "select", [("track", "a".into())]),
            )
            .unwrap();
            let seek = command(
                0,
                "owner",
                "seek",
                [
                    ("track", "a".into()),
                    ("occurrence", 1u64.into()),
                    ("position_ms", 900u64.into()),
                ],
            );
            let current = run(&live, seek).unwrap();
            let leave = |client, occurrence: u64| {
                command(
                    0,
                    client,
                    "leave",
                    [
                        ("track", "a".into()),
                        ("occurrence", occurrence.into()),
                        ("position_ms", 800u64.into()),
                    ],
                )
            };
            assert_eq!(run(&live, leave("owner", 1)), Err("changed"));
            assert_eq!(run(&current, leave("foreign", 1)), Err("changed"));
            assert_eq!(run(&current, leave("owner", 2)), Err("changed"));
            assert_eq!(dir.run(2., probe).unwrap(), current);
            let left = run(&current, leave("owner", 1)).unwrap();
            assert_eq!(left.get("position_ms"), current.get("position_ms"));
            assert_eq!(left.get("position_seq"), current.get("position_seq"));
            assert_eq!(left.get("owner"), Some(&Value::Null));
            assert_eq!(run(&left, command(0, "owner", "leave", [])), Err("changed"));
        }
    }

    #[test]
    fn independent_session_queues_leases_and_paused_takeover() {
        let dir = Fixture::new();
        let default = dir
            .run(
                1.,
                command(0, "legacy", "enqueue", [("track", "saved".into())]),
            )
            .unwrap();
        let disk = fs::read(dir.0.join("room.json")).unwrap();
        let begin = |slot, owner, items: &[&str]| {
            let state = dir.run(1., poll(slot)).unwrap();
            assert_eq!(state.get("session"), Some(&slot.into()));
            dir.run(
                1.,
                scoped(
                    slot,
                    Some(&state),
                    command(0, owner, "sequence", [("tracks", queue(items))]),
                ),
            )
            .unwrap()
        };
        let a = begin(1, "one", &["t", "u", "u"]);
        let b = begin(2, "two", &["t", "v"]);
        let pause = command(
            0,
            "one",
            "pause",
            [
                ("track", "t".into()),
                ("occurrence", 1u64.into()),
                ("position_ms", 4200u64.into()),
            ],
        );
        assert_eq!(
            dir.run(2., scoped(2, Some(&a), pause.clone())),
            Err("changed")
        );
        let paused = dir.run(2., scoped(1, Some(&a), pause.clone())).unwrap();
        assert_eq!(dir.run(2., scoped(1, Some(&a), pause)), Err("changed"));
        let take = command(
            0,
            "three",
            "take",
            [("track", "t".into()), ("occurrence", 1u64.into())],
        );
        let moved = dir.run(3., scoped(1, Some(&paused), take.clone())).unwrap();
        assert_eq!(moved.get("owner"), Some(&"three".into()));
        assert_eq!(moved.get("position_ms"), Some(&4200u64.into()));
        assert_eq!(moved.get("playing"), Some(&false.into()));
        assert_eq!(moved.get("queue"), Some(&queue(&["u", "u"])));
        assert_eq!(dir.run(3., poll(2)).unwrap(), b);
        let live = dir.run(10., scoped(2, Some(&b), take)).unwrap();
        assert_eq!(live.get("playing"), Some(&true.into()));
        assert_eq!(live.get("queue"), Some(&queue(&["v"])));
        assert!(live.get("position_ms").is_none());
        let expired = dir.run(18., poll(1)).unwrap();
        assert_eq!(expired.get("owner"), Some(&Value::Null));
        assert_eq!(expired.get("position_ms"), Some(&4200u64.into()));
        assert_eq!(dir.run(18., poll(2)).unwrap(), live);
        assert_eq!(dir.state(18., "legacy"), default);
        assert_eq!(fs::read(dir.0.join("room.json")).unwrap(), disk);
        dir.assert_files();
    }

    #[test]
    fn scoped_wire_validation_and_library_boundaries() {
        let dir = Fixture::empty();
        let media = Fixture::empty();
        let state = dir.0.canonicalize().unwrap();
        crate::scan(&state, &media.0.canonicalize().unwrap(), false).unwrap();
        let engine = crate::Engine::open(&state).unwrap();
        let wire =
            |req: Value| json::parse(&crate::reply(&engine, req.stringify().as_bytes())).unwrap();
        let invalid = object([("ok", false.into()), ("error", "invalid".into())]);
        for slot in [
            Value::Null,
            true.into(),
            0u64.into(),
            9u64.into(),
            "1".into(),
            "../x".into(),
            Value::Num("1.5".into()),
        ] {
            assert_eq!(
                wire(object([("op", "state".into()), ("session", slot)])),
                invalid
            );
        }
        for op in ["search", "audio_capabilities", "read_binary", "playlists"] {
            assert_eq!(
                wire(object([("op", op.into()), ("session", 1u64.into())])),
                invalid
            );
        }
        for key in ["sessionId", "session_id", "sessionRev", "session_rev"] {
            assert_eq!(
                wire(object([("op", "state".into()), (key, "1".into())])),
                invalid
            );
        }
        let first = wire(poll(8)).get("result").unwrap().clone();
        let clear = command(0, "one", "clear", []);
        assert_eq!(wire(scoped(8, None, clear.clone())), invalid);
        let request = scoped(8, Some(&first), clear);
        assert!(request.get("rev").is_none());
        let other = Fixture::new();
        assert_eq!(other.run(1., request.clone()), Err("changed"));
        other.run(1., poll(8)).unwrap();
        assert_eq!(other.run(1., request.clone()), Err("changed"));
        assert_eq!(wire(request.clone()).get("ok"), Some(&true.into()));
        assert_eq!(wire(request).get("error"), Some(&"changed".into()));
        assert_eq!(dir.state(2., "legacy").get("rev"), Some(&0u64.into()));
    }

    #[test]
    fn lease_refresh_expiration_and_clock_reversal() {
        let dir = Fixture::new();
        let start = dir
            .run(10., command(0, "one", "select", [("track", "a".into())]))
            .unwrap();
        assert_eq!(start.get("owner"), Some(&"one".into()));
        assert!(start.get("heartbeat").is_none());
        dir.run(11., command(1, "two", "enqueue", [("track", "b".into())]))
            .unwrap();
        dir.state(12.99, "one");
        let heartbeat = || {
            let store = Store::lock(&dir.0).unwrap();
            Store::load(&store.dir).unwrap().unwrap().heartbeat
        };
        assert_eq!(heartbeat(), Some(10.));
        dir.state(13., "one");
        assert_eq!(heartbeat(), Some(13.));
        assert_eq!(dir.state(27.99, "two").get("rev"), Some(&2usize.into()));
        assert_eq!(dir.run(28., command(2, "one", "play", [])), Err("changed"));
        assert_eq!(
            dir.state(28., "one"),
            object([
                ("rev", 3usize.into()),
                ("owner", Value::Null),
                ("track", "a".into()),
                ("playing", false.into()),
                ("queue", queue(&["b"])),
                ("occurrence", 1usize.into())
            ])
        );
        let resumed = dir.run(29., command(3, "two", "play", [])).unwrap();
        assert_eq!(resumed.get("owner"), Some(&"two".into()));
        assert_eq!(dir.state(28., "two").get("rev"), Some(&5usize.into()));
        assert_eq!(dir.state(28., "two").get("playing"), Some(&false.into()));
    }

    #[test]
    fn sequence_and_edits_preserve_repeated_occurrences_and_ownership() {
        let dir = Fixture::new();
        let run = |req| dir.run(100., req).unwrap();
        run(command(0, "one", "select", [("track", "a".into())]));
        run(command(1, "two", "enqueue", [("track", "old".into())]));
        let seq = command(
            2,
            "two",
            "sequence",
            [
                ("tracks", queue(&["a", "b", "a", "a"])),
                ("here", false.into()),
            ],
        );
        let checks = Cell::new(0);
        let started = transact(
            &dir.0,
            &seq,
            &dir.stamp(),
            |_| {
                checks.set(checks.get() + 1);
                true
            },
            || Ok(100.),
        )
        .unwrap();
        assert_eq!(checks.get(), 2);
        assert_eq!(started.get("queue"), Some(&queue(&["b", "a", "a"])));
        assert_eq!(started.get("playlist"), Some(&true.into()));
        for (req, expected) in [
            (
                command(3, "two", "prepend", [("track", "a".into())]),
                queue(&["a", "b", "a", "a"]),
            ),
            (
                command(
                    4,
                    "two",
                    "move",
                    [("index", 1usize.into()), ("to", 3usize.into())],
                ),
                queue(&["a", "a", "a", "b"]),
            ),
            (
                command(
                    5,
                    "two",
                    "move",
                    [("index", 3usize.into()), ("to", 0usize.into())],
                ),
                queue(&["b", "a", "a", "a"]),
            ),
            (
                command(6, "two", "remove", [("index", 1usize.into())]),
                queue(&["b", "a", "a"]),
            ),
        ] {
            let state = run(req);
            assert_eq!(state.get("queue"), Some(&expected));
            assert_eq!(state.get("occurrence"), Some(&2usize.into()));
            assert_eq!(state.get("owner"), Some(&"one".into()));
        }
        let repeat = run(command(
            7,
            "two",
            "sequence",
            [("tracks", queue(&["a", "a"])), ("here", true.into())],
        ));
        assert_eq!(repeat.get("owner"), Some(&"two".into()));
        let single = run(command(8, "one", "select", [("track", "a".into())]));
        assert!(single.get("playlist").is_none());
        assert_eq!(single.get("queue"), Some(&queue(&["a"])));
        assert_eq!(single.get("occurrence"), Some(&4usize.into()));
        run(command(9, "one", "pause", []));
        let taken = run(command(10, "one", "take", []));
        assert_eq!(taken.get("playing"), Some(&false.into()));
        assert_eq!(taken.get("owner"), Some(&"one".into()));
        run(command(11, "one", "clear", []));
        let stopped = run(command(12, "one", "next", []));
        assert_eq!(stopped.get("occurrence"), Some(&4usize.into()));
        assert_eq!(stopped, dir.state(100., "one"));
    }

    #[test]
    fn legacy_import_is_create_only_and_next_skips_unavailable_prefixes() {
        let dir = Fixture::new();
        let legacy = object([
            ("rev", 9usize.into()),
            ("owner", Value::Null),
            ("track", "a".into()),
            ("playing", false.into()),
            ("queue", queue(&["absent", "absent", "a", "absent"])),
        ]);
        import(&dir.0, &legacy).unwrap();
        let played = dir.run(100., command(9, "one", "play", [])).unwrap();
        assert_eq!(played.get("occurrence"), Some(&0usize.into()));
        assert_eq!(import(&dir.0, &legacy), Err("changed"));
        let next = dir.run(100., command(10, "two", "next", [])).unwrap();
        assert_eq!(next.get("queue"), Some(&queue(&["absent"])));
        assert_eq!(next.get("playing"), Some(&true.into()));
        let end = dir.run(100., command(11, "two", "next", [])).unwrap();
        assert_eq!(end.get("queue"), Some(&queue(&[])));
        assert_eq!(end.get("owner"), Some(&"one".into()));
        assert_eq!(end.get("track"), Some(&"a".into()));
        assert_eq!(end.get("occurrence"), Some(&1usize.into()));
        assert_eq!(end.get("playing"), Some(&false.into()));
        dir.assert_files();
    }

    #[test]
    fn import_validates_state_and_preserves_private_lease_and_counters() {
        let dir = Fixture::new();
        let mut legacy = Room {
            owner: Some("x".into()),
            track: Some("a".into()),
            playing: true,
            playlist: Some(true),
            heartbeat: Some(10.25),
            cursor: None,
            occurrence: u64::MAX,
            rev: 6,
            queue: vec!["bad/id".into()],
        };
        assert_eq!(import(&dir.0, &legacy.value(true)), Err("invalid"));
        legacy.queue = vec!["b".into()];
        import(&dir.0, &legacy.value(true)).unwrap();
        assert_eq!(dir.state(24.99, "y"), legacy.value(false));
        assert_eq!(dir.run(25., command(6, "x", "next", [])), Err("range"));
        assert_eq!(dir.state(25., "y"), legacy.value(false));
        let expired = dir.state(25.25, "y");
        assert_eq!(expired.get("rev"), Some(&7usize.into()));
        assert_eq!(expired.get("owner"), Some(&Value::Null));
        assert_eq!(expired.get("playlist"), Some(&true.into()));
        assert_eq!(expired.get("queue"), Some(&queue(&["b"])));
    }

    #[test]
    fn reports_are_owner_only_ordered_and_do_not_conflict_with_the_queue() {
        let dir = Fixture::new();
        let run = |req| dir.run(10., req);
        let first = run(command(
            0,
            "one",
            "sequence",
            [("tracks", queue(&["a", "a"]))],
        ))
        .unwrap();
        assert!(first.get("position_ms").is_none());
        let sample = |rev, client, track: &str, occ: u64, seq: u64, ms: u64| {
            command(
                rev,
                client,
                "position",
                [
                    ("track", track.into()),
                    ("occurrence", occ.into()),
                    ("position_seq", seq.into()),
                    ("position_ms", ms.into()),
                ],
            )
        };
        let reported = run(sample(1, "one", "a", 1, 0, 9300)).unwrap();
        assert_eq!(reported.get("rev"), first.get("rev"));
        assert_eq!(reported.get("position_seq"), Some(&1u64.into()));
        assert_eq!(dir.state(10., "two"), reported);
        for req in [
            sample(1, "two", "a", 1, 1, 10000),
            sample(1, "one", "a", 2, 1, 10000),
            sample(1, "one", "b", 1, 1, 10000),
            sample(1, "one", "a", 1, 0, 10000),
            sample(1, "one", "a", 1, 2, 10000),
            sample(1, "one", "a", 1, 1, 9250),
            sample(1, "one", "a", 1, 1, 9300),
            sample(0, "one", "a", 1, 1, 10000),
        ] {
            assert_eq!(run(req), Err("changed"));
        }
        assert_eq!(dir.state(10., "two"), reported);
        let edited = run(command(1, "two", "enqueue", [("track", "b".into())])).unwrap();
        assert_eq!(edited.get("position_ms"), Some(&9300u64.into()));
        assert_eq!(run(sample(1, "one", "a", 1, 1, 10000)), Err("changed"));
        let second = run(command(2, "two", "next", [])).unwrap();
        assert_eq!(second.get("track"), reported.get("track"));
        assert_eq!(second.get("occurrence"), Some(&2u64.into()));
        assert!(second.get("position_ms").is_none());
        assert_eq!(run(sample(3, "one", "a", 1, 0, 10000)), Err("changed"));
        run(sample(3, "one", "a", 2, 0, 200)).unwrap();
    }

    #[test]
    fn seeks_survive_handoff_pause_expiry_and_stale_replies() {
        let dir = Fixture::new();
        let run = |req| dir.run(10., req);
        run(command(0, "one", "select", [("track", "a".into())])).unwrap();
        let seek = |rev, occ: u64, ms: Value| {
            command(
                rev,
                "two",
                "seek",
                [
                    ("track", "a".into()),
                    ("occurrence", occ.into()),
                    ("position_ms", ms),
                ],
            )
        };
        let report = |rev, client, seq: u64, ms: u64| {
            command(
                rev,
                client,
                "position",
                [
                    ("track", "a".into()),
                    ("occurrence", 1u64.into()),
                    ("position_seq", seq.into()),
                    ("position_ms", ms.into()),
                ],
            )
        };
        run(report(1, "one", 0, 9000)).unwrap();
        for bad in [
            Value::Null,
            true.into(),
            "9".into(),
            Value::Num("-1".into()),
            Value::Num("1.5".into()),
        ] {
            assert_eq!(run(seek(1, 1, bad)), Err("invalid"));
        }
        assert_eq!(run(seek(1, 1, (1u64 << 32).into())), Err("range"));
        assert_eq!(run(seek(1, 2, 3000u64.into())), Err("changed"));
        let jumped = run(seek(1, 1, 3000u64.into())).unwrap();
        assert_eq!(jumped.get("rev"), Some(&2u64.into()));
        assert_eq!(jumped.get("seek_rev"), jumped.get("rev"));
        assert_eq!(jumped.get("position_ms"), Some(&3000u64.into()));
        assert_eq!(jumped.get("owner"), Some(&"one".into()));
        assert_eq!(jumped.get("playing"), Some(&true.into()));
        assert_eq!(run(report(1, "one", 1, 9500)), Err("changed"));
        assert_eq!(run(seek(1, 1, 7000u64.into())), Err("changed"));
        let take = |occ: u64| {
            command(
                2,
                "two",
                "take",
                [("track", "a".into()), ("occurrence", occ.into())],
            )
        };
        assert_eq!(run(take(2)), Err("changed"));
        let moved = run(take(1)).unwrap();
        assert_eq!(moved.get("position_ms"), jumped.get("position_ms"));
        assert_eq!(moved.get("occurrence"), jumped.get("occurrence"));
        assert_eq!(run(report(3, "one", 2, 5000)), Err("changed"));
        run(report(3, "two", 2, 4200)).unwrap();
        let pause = |client| {
            command(
                3,
                client,
                "pause",
                [
                    ("track", "a".into()),
                    ("occurrence", 1u64.into()),
                    ("position_ms", 4450u64.into()),
                ],
            )
        };
        assert_eq!(run(pause("one")), Err("changed"));
        let paused = run(pause("two")).unwrap();
        assert_eq!(paused.get("position_ms"), Some(&4450u64.into()));
        assert_eq!(run(report(4, "two", 4, 5000)), Err("changed"));
        run(seek(4, 1, 1200u64.into())).unwrap();
        let back = run(command(5, "one", "take", [])).unwrap();
        assert_eq!(back.get("playing"), Some(&false.into()));
        assert_eq!(back.get("position_ms"), Some(&1200u64.into()));
        let expired = dir.state(26., "two");
        assert_eq!(expired.get("owner"), Some(&Value::Null));
        assert_eq!(expired.get("playing"), Some(&false.into()));
        assert_eq!(expired.get("position_ms"), back.get("position_ms"));
        let resumed = dir.run(27., command(7, "two", "play", [])).unwrap();
        assert_eq!(resumed.get("position_ms"), back.get("position_ms"));
        assert_eq!(resumed.get("owner"), Some(&"two".into()));
        let saved = json::parse(&fs::read_to_string(dir.0.join("room.json")).unwrap()).unwrap();
        let copy = Fixture::new();
        import(&copy.0, &saved).unwrap();
        assert_eq!(copy.state(27., "other"), resumed);
        let rewind = dir.run(27., seek(8, 1, 0u64.into())).unwrap();
        assert_eq!(rewind.get("position_ms"), Some(&0u64.into()));
        let edited = dir.run(27., command(9, "one", "clear", [])).unwrap();
        assert_eq!(edited.get("seek_rev"), rewind.get("rev"));
        assert_eq!(edited.get("position_seq"), rewind.get("position_seq"));
        let Value::Object(mut fields) = saved else {
            panic!()
        };
        fields.remove("position_seq");
        assert!(Room::decode(&Value::Object(fields)).is_err());
    }

    #[test]
    fn invalid_or_stale_requests_never_commit_partial_edits() {
        let dir = Fixture::new();
        let run = |req| dir.run(1., req);
        for action in ["play", "pause", "take", "other"] {
            assert_eq!(run(command(0, "x", action, [])), Err("invalid"));
        }
        let before = run(command(
            0,
            "x",
            "sequence",
            [("tracks", queue(&["a", "a", "a"]))],
        ))
        .unwrap();
        for rev in [
            0usize.into(),
            true.into(),
            Value::Num("1.0".into()),
            "1".into(),
        ] {
            assert_eq!(
                run(command(
                    1,
                    "x",
                    "remove",
                    [("rev", rev), ("index", 0usize.into())]
                )),
                Err("changed")
            );
        }
        for index in [
            Value::Num("-1".into()),
            2usize.into(),
            Value::Num("0.0".into()),
            false.into(),
            Value::Null,
            "1".into(),
        ] {
            assert_eq!(
                run(command(1, "x", "remove", [("index", index.clone())])),
                Err("invalid")
            );
            assert_eq!(
                run(command(
                    1,
                    "x",
                    "move",
                    [("index", 0usize.into()), ("to", index)]
                )),
                Err("invalid")
            );
        }
        for tracks in [
            queue(&[]),
            queue(&["a"; 501]),
            queue(&[&"x".repeat(65)]),
            "x".into(),
            Value::Array(vec!["absent".into(), false.into()]),
        ] {
            assert_eq!(
                run(command(1, "x", "sequence", [("tracks", tracks)])),
                Err("invalid")
            );
        }
        for invalid in [
            command(
                1,
                "x",
                "select",
                [("track", "a".into()), ("here", 1usize.into())],
            ),
            command(1, "x", "prepend", [("track", "a/b".into())]),
            command(1, "a_b", "clear", []),
        ] {
            assert_eq!(run(invalid), Err("invalid"));
        }
        assert_eq!(
            run(command(
                1,
                "x",
                "sequence",
                [("tracks", queue(&["b", "absent"]))]
            )),
            Err("missing")
        );
        assert_eq!(
            run(command(1, "x", "select", [("track", "absent".into())])),
            Err("missing")
        );
        assert_eq!(dir.state(1., "x"), before);
        let id = "a".repeat(64);
        run(command(
            1,
            "x",
            "sequence",
            [("tracks", queue(&[id.as_str(); 500]))],
        ))
        .unwrap();
        let full = run(command(2, "x", "enqueue", [("track", id.into())])).unwrap();
        assert_eq!(
            run(command(3, "x", "prepend", [("track", "a".into())])),
            Err("invalid")
        );
        assert_eq!(dir.state(1., "x"), full);
    }

    #[test]
    fn guards_private_state_and_refuses_corruption() {
        let dir = Fixture::new();
        let req = object([("op", "state".into())]);
        let poll = |path: &Path| request(path, &req, &dir.stamp(), |_| false);
        assert_eq!(poll(&dir.0).unwrap(), Room::default().value(false));
        let alias = dir.0.join("alias");
        symlink(&dir.0, &alias).unwrap();
        assert_eq!(poll(&alias), Err(IO));
        fs::remove_file(&alias).unwrap();
        for name in ["room.lock", "room.json"] {
            let path = dir.0.join(name);
            let meta = path.metadata().unwrap();
            assert_eq!(meta.mode() & 0o777, 0o600);
            assert_eq!(meta.nlink(), 1);
            fs::hard_link(&path, &alias).unwrap();
            assert_eq!(poll(&dir.0), Err(IO));
            fs::remove_file(&alias).unwrap();
            fs::rename(&path, &alias).unwrap();
            symlink(&alias, &path).unwrap();
            assert_eq!(poll(&dir.0), Err(IO));
            fs::remove_file(&path).unwrap();
            fs::rename(&alias, &path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
            assert_eq!(poll(&dir.0), Err(IO));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let path = dir.0.join("room.json");
        for bad in [
            b"{".to_vec(),
            b"{}".to_vec(),
            vec![0xff],
            vec![b' '; MAX_BYTES as usize + 1],
        ] {
            fs::write(&path, &bad).unwrap();
            assert_eq!(poll(&dir.0), Err(IO));
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
    }

    #[test]
    fn simultaneous_controls_have_only_one_winner() {
        let dir = Fixture::new();
        let initial = dir.run(1., poll(1)).unwrap();
        let add = |track: &str| command(0, "x", "enqueue", [("track", track.into())]);
        race(&dir, add("a"));
        race(&dir, scoped(1, Some(&initial), add("b")));
        assert_eq!(dir.state(5., "x").get("queue"), Some(&queue(&["a"])));
        assert_eq!(
            dir.run(5., poll(1)).unwrap().get("queue"),
            Some(&queue(&["b"]))
        );
    }

    fn race(dir: &Fixture, req: Value) {
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        request(&dir.0, &req, &dir.stamp(), |_| true)
                    })
                })
                .collect();
            let mut wins = 0;
            for handle in handles {
                match handle.join().unwrap() {
                    Ok(_) => wins += 1,
                    Err(error) => assert_eq!(error, "changed"),
                }
            }
            assert_eq!(wins, 1);
        });
    }
}
