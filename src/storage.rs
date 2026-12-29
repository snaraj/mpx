//! Private state publication and directory-relative, no-follow media reads.
use crate::Result;
use std::ffi::{CStr, CString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::raw::{c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

extern "C" {
    fn openat(dir: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn renameat(old: c_int, from: *const c_char, new: c_int, to: *const c_char) -> c_int;
    fn unlinkat(dir: c_int, name: *const c_char, flags: c_int) -> c_int;
    fn flock(fd: c_int, operation: c_int) -> c_int;
    fn geteuid() -> u32;
    fn getegid() -> u32;
}
#[cfg(target_os = "macos")]
const FLAGS: i32 = 0x100 | 0x1000000 | 4; // NOFOLLOW, CLOEXEC, NONBLOCK
                                          // Linux ARM and AArch64 use different O_NOFOLLOW and O_DIRECTORY bits
                                          // from the generic Linux definitions. Both matter in check_missing.
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const FLAGS: i32 = 0o100000 | 0o2000000 | 0o4000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const FLAGS: i32 = 0o400000 | 0o2000000 | 0o4000;
#[cfg(target_os = "macos")]
const DIRECTORY: i32 = 0x100000;
#[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
const DIRECTORY: i32 = 0o40000;
#[cfg(all(
    target_os = "linux",
    not(any(target_arch = "arm", target_arch = "aarch64"))
))]
const DIRECTORY: i32 = 0o200000;
pub fn local(path: &Path) -> Result<PathBuf> {
    path.canonicalize().map_err(|_| "missing")
}
pub const IO: &str = "unavailable";
pub const CHANGED: &str = "changed";
pub(crate) fn file_id(file: &File) -> Result<String> {
    Ok(identity(&file.metadata().map_err(|_| IO)?))
}
pub(crate) fn file_stamp(file: &File) -> Result<String> {
    Ok(signature(&file.metadata().map_err(|_| IO)?))
}
pub(crate) fn catalog_stamp(dir: &Path) -> Result<String> {
    Ok(signature(
        &dir.join("library.mpx").symlink_metadata().map_err(|_| IO)?,
    ))
}
pub fn identity(m: &Metadata) -> String {
    format!("{}/{}", m.dev(), m.ino())
}
// Some mounted images give every entry only whole-second timestamps.
// After a remount, device and inode numbers can recur too.
pub(crate) fn coarse(m: &Metadata) -> bool {
    m.mtime_nsec() == 0 && m.ctime_nsec() == 0
}
pub fn signature(m: &Metadata) -> String {
    format!(
        "{}/{}/{}/{}",
        identity(m),
        m.len(),
        m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128,
        m.ctime() as i128 * 1_000_000_000 + m.ctime_nsec() as i128
    )
}
fn create_private(p: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        _ => Err(IO),
    }
}

// A setgid parent can propagate the setgid bit, but private children must
// never grant access to group or other users, even on a shared state volume.
pub fn subdir(p: &Path) -> Result<()> {
    create_private(p)?;
    let m = p.symlink_metadata().map_err(|_| IO)?;
    if !m.is_dir() || m.uid() != unsafe { geteuid() } || m.mode() & 0o077 != 0 {
        return Err(IO);
    }
    Ok(())
}
fn state_mode(mode: u32, same_group: bool) -> bool {
    mode & 0o077 == 0 || (same_group && mode & 0o7777 == 0o2770)
}

pub(crate) fn state_fd(path: &Path) -> Result<File> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FLAGS | DIRECTORY)
        .open(path)
        .map_err(|_| IO)?;
    let meta = dir.metadata().map_err(|_| IO)?;
    // Validate the descriptor used for openat/renameat, not just the pathname.
    if meta.uid() != unsafe { geteuid() }
        || !state_mode(meta.mode(), meta.gid() == unsafe { getegid() })
        || path.canonicalize().map_err(|_| IO)? != path
    {
        return Err(IO);
    }
    Ok(dir)
}

/// Create only a missing leaf. Never chmod or chown an existing volume.
pub fn state_dir(dir: &Path) -> Result<()> {
    let parent = dir.parent().ok_or(IO)?;
    if !dir.is_absolute() || parent.canonicalize().map_err(|_| IO)? != parent {
        return Err(IO);
    }
    create_private(dir)?;
    state_fd(dir).map(drop)
}

fn parent_fd(path: &Path) -> Result<(File, CString)> {
    let parent = path.parent().ok_or(IO)?;
    let name = CString::new(path.file_name().ok_or(IO)?.as_bytes()).map_err(|_| IO)?;
    Ok((state_fd(parent)?, name))
}
pub fn private_file(p: &Path) -> Result<File> {
    let (parent, name) = parent_fd(p)?;
    private_file_at(&parent, &name)
}
/// Open one fixed state file relative to an already validated directory.
pub(crate) fn private_leaf(parent: &File, leaf: &str) -> Result<File> {
    if Path::new(leaf).file_name() != Some(leaf.as_ref()) {
        return Err(IO);
    }
    private_file_at(parent, &CString::new(leaf).map_err(|_| IO)?)
}
fn private_file_at(parent: &File, name: &CStr) -> Result<File> {
    let fd = unsafe { openat(parent.as_raw_fd(), name.as_ptr(), FLAGS) };
    if fd < 0 {
        return Err(
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound {
                "missing"
            } else {
                IO
            },
        );
    }
    let f = unsafe { File::from_raw_fd(fd) };
    let m = f.metadata().map_err(|_| IO)?;
    if !m.is_file() || m.uid() != unsafe { geteuid() } || m.mode() & 0o077 != 0 || m.nlink() != 1 {
        return Err(IO);
    }
    Ok(f)
}
/// Compare the active catalog through the same directory as the locked room.
pub(crate) fn check_catalog(dir: &File, expected: &str) -> Result<()> {
    let file = private_file_at(dir, c"library.mpx")?;
    if signature(&file.metadata().map_err(|_| IO)?) != expected {
        return Err(CHANGED);
    }
    Ok(())
}
pub fn nonce() -> Result<String> {
    let mut b = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|_| IO)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}
pub fn publish(dest: &Path, fill: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    publish_checked(dest, fill, |_| Ok(()))
}
pub(crate) fn publish_checked<Guard>(
    dest: &Path,
    fill: impl FnOnce(&mut File) -> Result<()>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    replace(dest, fill, |_, _| Ok(()), check)
}
/// Publish a catalog once resident readers are ready for it.
pub(crate) fn publish_catalog<Guard>(
    dest: &Path,
    fill: impl FnOnce(&mut File) -> Result<()>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    replace(dest, fill, offer, check)
}
/// A complete catalog that resident readers can load before it is published.
pub(crate) const NEXT: &str = ".mpx-next";
/// How long a scan waits for them. After that the first request loads the
/// published catalog itself.
pub(crate) const READERS: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });

fn readers(parent: &File) -> Result<File> {
    // Scans create this directory. Nothing else locks it.
    let fd = unsafe { openat(parent.as_raw_fd(), c"verified".as_ptr(), FLAGS | DIRECTORY) };
    if fd < 0 {
        return Err(IO);
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
/// Held by a resident reader that has not loaded a waiting catalog. The
/// system releases it when the reader exits.
pub(crate) fn reading(dir: &Path) -> Result<File> {
    let lock = readers(&state_fd(dir)?)?;
    // LOCK_SH | LOCK_NB
    if unsafe { flock(lock.as_raw_fd(), 1 | 4) } != 0 {
        return Err(IO);
    }
    Ok(lock)
}
/// Show the finished candidate to resident readers and wait until each has
/// loaded it. The caller holds the writer lock and keeps the returned lock
/// through the rename.
fn offer(parent: &File, name: &mut CString) -> Result<Option<File>> {
    let d = parent.as_raw_fd();
    let next = CString::new(NEXT).map_err(|_| IO)?;
    // Without the directory no reader can hold the lock either.
    let Ok(lock) = readers(parent) else {
        return Ok(None);
    };
    // LOCK_EX | LOCK_NB
    let loaded = || unsafe { flock(lock.as_raw_fd(), 2 | 4) } == 0;
    if !loaded() {
        if unsafe { renameat(d, name.as_ptr(), d, next.as_ptr()) } != 0 {
            return Err(IO);
        }
        *name = next;
        let start = Instant::now();
        while !loaded() && start.elapsed() < READERS {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Ok(Some(lock))
}
fn replace<Offer, Guard>(
    dest: &Path,
    fill: impl FnOnce(&mut File) -> Result<()>,
    offer: impl FnOnce(&File, &mut CString) -> Result<Offer>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    let (parent, name) = parent_fd(dest)?;
    let mut tmp = CString::new(format!(".mpx-{}", nonce()?)).map_err(|_| IO)?;
    #[cfg(target_os = "macos")]
    const CREATE_EXCL: i32 = 0x200 | 0x800;
    #[cfg(target_os = "linux")]
    const CREATE_EXCL: i32 = 0o100 | 0o200;
    let d = parent.as_raw_fd();
    // All transaction operations use the same pinned directory, including
    // cleanup if fsync or atomic publication fails.
    let fd = unsafe { openat(d, tmp.as_ptr(), FLAGS | CREATE_EXCL | 1, 0o600 as c_int) };
    if fd < 0 {
        return Err(IO);
    }
    let mut f = unsafe { File::from_raw_fd(fd) };
    let r = (|| {
        fill(&mut f)?;
        f.sync_all().map_err(|_| IO)?;
        let offered = offer(&parent, &mut tmp)?;
        let guard = check(&parent)?;
        if unsafe { renameat(d, tmp.as_ptr(), d, name.as_ptr()) } != 0 {
            return Err(IO);
        }
        drop(guard);
        drop(offered);
        parent.sync_all().map_err(|_| IO)
    })();
    if r.is_err() {
        unsafe {
            unlinkat(d, tmp.as_ptr(), 0);
        }
    }
    r
}
pub fn store(dest: &Path, data: &[u8]) -> Result<()> {
    publish(dest, |w| w.write_all(data).map_err(|_| IO))
}
pub fn lock(dir: &Path) -> Result<File> {
    let f = state_fd(dir)?;
    // The lock lasts until this file descriptor closes. Use an independent
    // directory for scan serialization so the daemon lifecycle lock cannot collide.
    if unsafe { flock(f.as_raw_fd(), 2 | 4) } != 0 {
        return Err(IO);
    }
    Ok(f)
}
pub struct Root {
    pub path: PathBuf,
    pub id: String,
    fd: File,
}

/// Verify a formerly indexed path before marking it absent. Walking *every*
/// component with O_DIRECTORY | O_NOFOLLOW also checks the leaf, without
/// opening a FIFO or device for reading. Only ENOENT proves absence.
pub fn check_missing(root: &Root, rel: &Path) -> Result<()> {
    if !rel
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(IO);
    }
    match root.open(rel, true) {
        Err("missing") => Ok(()),
        _ => Err(CHANGED),
    }
}
impl Root {
    pub fn bind(media: &Path, expected: Option<&str>) -> Result<Self> {
        if !media.is_absolute()
            || media.parent().is_none()
            || media.canonicalize().map_err(|_| IO)? != media
        {
            return Err(IO);
        }
        let fd = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS | DIRECTORY)
            .open(media)
            .map_err(|_| IO)?;
        let id = identity(&fd.metadata().map_err(|_| IO)?);
        if expected.is_some_and(|s| s != id) {
            return Err(CHANGED);
        }
        Ok(Root {
            path: media.into(),
            id,
            fd,
        })
    }
    fn open(&self, rel: &Path, directory: bool) -> Result<File> {
        let mut parts = rel.components().peekable();
        let mut current = self.fd.try_clone().map_err(|_| IO)?;
        if parts.peek().is_none() && !directory {
            return Err(IO);
        }
        while let Some(c) = parts.next() {
            let Component::Normal(name) = c else {
                return Err(IO);
            };
            let name = CString::new(name.as_bytes()).map_err(|_| IO)?;
            let folder = parts.peek().is_some() || directory;
            let flags = FLAGS | if folder { DIRECTORY } else { 0 };
            // Each parent stays pinned through the next open. No path component
            // follows links and FIFOs never block the worker.
            let fd = unsafe { openat(current.as_raw_fd(), name.as_ptr(), flags) };
            if fd < 0 {
                return Err(
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound {
                        "missing"
                    } else {
                        IO
                    },
                );
            }
            current = unsafe { File::from_raw_fd(fd) };
            let meta = current.metadata().map_err(|_| IO)?;
            if !folder && (!meta.is_file() || meta.nlink() != 1) {
                return Err(IO);
            }
        }
        Ok(current)
    }
    pub fn entries(&self, rel: &Path) -> Result<Vec<String>> {
        let f = self.open(rel, true)?;
        let before = identity(&f.metadata().map_err(|_| IO)?);
        let path = self.path.join(rel);
        let check = || -> Result<()> {
            let now = path.symlink_metadata().map_err(|_| IO)?;
            if !now.is_dir() || identity(&now) != before {
                return Err(CHANGED);
            }
            Ok(())
        };
        check()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&path).map_err(|_| IO)? {
            let entry = entry.map_err(|_| IO)?;
            let kind = entry.file_type().map_err(|_| IO)?;
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let name = entry.file_name().into_string().map_err(|_| "invalid")?;
            if !name.starts_with('.') {
                names.push(name)
            }
        }
        if identity(&self.open(rel, true)?.metadata().map_err(|_| IO)?) != before {
            return Err(CHANGED);
        }
        check()?;
        names.sort_unstable();
        Ok(names)
    }
    pub fn access(&self, rel: &Path) -> Result<File> {
        self.open(rel, false)
    }
    pub fn snapshot<T>(
        &self,
        rel: &Path,
        sig: &str,
        op: impl FnOnce(&mut File) -> Result<T>,
    ) -> Result<T> {
        let mut f = self.access(rel)?;
        let check = |f: &File| -> Result<()> {
            if signature(&f.metadata().map_err(|_| IO)?) != sig {
                return Err(CHANGED);
            }
            Ok(())
        };
        check(&f)?;
        let result = op(&mut f);
        check(&f)?;
        check(&self.access(rel)?)?;
        result
    }
}

#[test]
fn state_permissions_require_the_effective_group_for_the_volume_exception() {
    for same_group in [false, true] {
        for mode in [0o700, 0o2700] {
            assert!(state_mode(mode, same_group));
        }
        for mode in [0o755, 0o770, 0o775, 0o2775, 0o2772, 0o707, 0o3770] {
            assert!(!state_mode(mode, same_group));
        }
        assert_eq!(state_mode(0o2770, same_group), same_group);
    }
}
