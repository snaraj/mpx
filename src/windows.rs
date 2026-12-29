//! Storage for the local Windows host. No network shares, junctions or streams.
//! Pin directory components without delete sharing during path-based operations.
#[path = "windows_acl.rs"]
mod acl;

use crate::Result;
use std::ffi::{c_void, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::{FileExt, MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Mutex;
pub const IO: &str = "unavailable";
pub const CHANGED: &str = "changed";
const REPARSE: u32 = 0x400;
const NOFOLLOW: u32 = 0x0020_0000;
const DIRECTORY: u32 = 0x0200_0000;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const SHARE_DELETE: u32 = 4;

#[repr(C)]
#[derive(Default)]
struct Info {
    attributes: u32,
    times: [u32; 6],
    volume: u32,
    size: [u32; 2],
    links: u32,
    index: [u32; 2],
}
#[repr(C)]
#[derive(Default)]
struct Basic {
    created: i64,
    accessed: i64,
    written: i64,
    changed: i64,
    attributes: u32,
}
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandle(handle: *mut c_void, info: *mut Info) -> i32;
    fn GetFileInformationByHandleEx(
        handle: *mut c_void,
        class: u32,
        data: *mut Basic,
        size: u32,
    ) -> i32;
    fn GetFinalPathNameByHandleW(handle: *mut c_void, path: *mut u16, size: u32, flags: u32)
        -> u32;
    fn GetDriveTypeW(name: *const u16) -> u32;
    fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
}
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(algorithm: *mut c_void, out: *mut u8, len: u32, flags: u32) -> i32;
}
pub fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    // SAFETY: request the system RNG, with the exact writable slice length.
    if unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            2,
        )
    } != 0
    {
        return Err(IO);
    }
    Ok(bytes.iter().map(|x| format!("{x:02x}")).collect())
}

fn wide(path: &Path) -> Result<Vec<u16>> {
    let mut buf: Vec<_> = path.as_os_str().encode_wide().collect();
    if buf.contains(&0) || buf.len() >= 32767 {
        return Err("invalid");
    }
    buf.push(0);
    Ok(buf)
}
fn info(f: &File) -> Result<Info> {
    let mut v = Info::default();
    // SAFETY: f is live. Info has BY_HANDLE_FILE_INFORMATION layout.
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut v) } == 0
        || v.attributes & REPARSE != 0
        || v.index == [0, 0]
    {
        return Err(IO);
    }
    Ok(v)
}
fn combine(pair: [u32; 2]) -> u64 {
    (u64::from(pair[0]) << 32) | u64::from(pair[1])
}
impl Info {
    fn id(&self) -> String {
        format!("{}/{}", self.volume, combine(self.index))
    }
}
pub fn file_id(f: &File) -> Result<String> {
    Ok(info(f)?.id())
}
pub fn file_stamp(f: &File) -> Result<String> {
    let data = info(f)?;
    let mut b = Basic::default();
    // SAFETY: class FileBasicInfo uses this exact structure and byte count.
    if unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            0,
            &mut b,
            std::mem::size_of::<Basic>() as u32,
        )
    } == 0
        || data.links != 1
        || b.attributes & REPARSE != 0
    {
        return Err(IO);
    }
    Ok(format!(
        "{}/{}/{}/{}",
        data.id(),
        combine(data.size),
        b.written,
        b.changed
    ))
}

fn final_path(file: &File) -> Result<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: query the normalized DOS name of this open handle. On
        // insufficient space Windows returns the required count with NUL.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        } as usize;
        if n == 0 || n > 32767 {
            return Err(IO);
        }
        if n < buf.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buf[..n])));
        }
        buf.resize(n + 1, 0);
    }
}

fn leaf(s: &str) -> Result<&str> {
    if s.is_empty()
        || s.ends_with(['.', ' '])
        || s.contains([':', '/', '\\', '\0'])
        || matches!(s, "." | "..")
    {
        return Err("invalid");
    }
    Ok(s)
}
fn map_error(e: io::Error) -> &'static str {
    if e.kind() == io::ErrorKind::NotFound {
        "missing"
    } else {
        IO
    }
}
fn folder(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ | SHARE_WRITE)
        .custom_flags(DIRECTORY | NOFOLLOW)
        .open(path)
        .map_err(map_error)?;
    info(&f)?;
    if !f.metadata().map_err(|_| IO)?.is_dir() {
        return Err(IO);
    }
    Ok(f)
}
fn pin(path: &Path) -> Result<Vec<File>> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err("invalid");
    };
    let (Prefix::VerbatimDisk(drive) | Prefix::Disk(drive)) = prefix.kind() else {
        return Err("invalid");
    };
    if parts.next() != Some(Component::RootDir) {
        return Err("invalid");
    }
    let root = [u16::from(drive), 58, 92, 0];
    // SAFETY: a single drive letter and terminated colon/backslash.
    if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
        return Err("invalid");
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    current.push(r"\");
    let mut dirs = Vec::new();
    for c in parts {
        let Component::Normal(name) = c else {
            return Err("invalid");
        };
        current.push(leaf(name.to_str().ok_or("invalid")?)?);
        dirs.push(folder(&current)?);
    }
    Ok(dirs)
}
pub fn local(path: &Path) -> Result<PathBuf> {
    // Reject UNC and device namespaces before any filesystem lookup.
    let abs = std::path::absolute(path).map_err(|_| "invalid")?;
    let dirs = pin(&abs)?;
    let last = dirs.last().ok_or("invalid")?;
    final_path(last)
}
pub fn separate(state: &Path, media: &Path) -> Result<()> {
    let parent = state.parent().ok_or("invalid")?;
    let source = pin(media)?;
    let id = file_id(source.last().ok_or("invalid")?)?;
    for d in pin(parent)? {
        if file_id(&d)? == id {
            return Err("invalid");
        }
    }
    if let Some(d) = pin(state)
        .or_else(|e| if e == "missing" { Ok(vec![]) } else { Err(e) })?
        .last()
    {
        let state_id = file_id(d)?;
        for ancestor in source {
            if file_id(&ancestor)? == state_id {
                return Err("invalid");
            }
        }
    }
    Ok(())
}

pub fn state_fd(path: &Path) -> Result<File> {
    let f = pin(path)?.pop().ok_or(IO)?;
    if final_path(&f)? != path {
        return Err(CHANGED);
    }
    acl::verify(&f)?;
    Ok(f)
}
pub fn state_dir(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or(IO)?;
    leaf(path.file_name().and_then(|v| v.to_str()).ok_or(IO)?)?;
    let _ancestors = pin(parent)?;
    acl::create(path)?;
    state_fd(path).map(drop)
}
pub fn subdir(path: &Path) -> Result<()> {
    let _parent = state_fd(path.parent().ok_or(IO)?)?;
    state_dir(path)
}
fn checked(file: File) -> Result<File> {
    if !file.metadata().map_err(|_| IO)?.is_file() || info(&file)?.links != 1 {
        return Err(IO);
    }
    Ok(file)
}
fn state_path(parent: &File) -> Result<(PathBuf, Vec<File>)> {
    let path = final_path(parent)?;
    let chain = pin(&path)?;
    if file_id(chain.last().ok_or(IO)?)? != file_id(parent)? {
        return Err(CHANGED);
    }
    Ok((path, chain))
}
pub fn private_leaf(parent: &File, name: &str) -> Result<File> {
    let (dir, _chain) = state_path(parent)?;
    let f = checked(
        OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW)
            .share_mode(SHARE_READ | SHARE_DELETE)
            .open(dir.join(leaf(name)?))
            .map_err(map_error)?,
    )?;
    acl::verify(&f)?;
    Ok(f)
}
pub fn private_file(path: &Path) -> Result<File> {
    let d = state_fd(path.parent().ok_or(IO)?)?;
    private_leaf(&d, path.file_name().and_then(|v| v.to_str()).ok_or(IO)?)
}
pub fn check_catalog(parent: &File, expected: &str) -> Result<()> {
    if file_stamp(&private_leaf(parent, "library.mpx")?)? != expected {
        return Err(CHANGED);
    }
    Ok(())
}
// An idle Windows reader would prevent the writer from replacing its
// target. Bind a live view for each read and reject stale offsets before
// reading any bytes. A hash-approved publication always keeps the original
// descriptor that was authenticated, never a new handle opened by name.
pub(crate) enum CatalogFile {
    Live(PathBuf),
    Published(File),
}
impl CatalogFile {
    pub fn reader(&self, expected: &str) -> Result<File> {
        let file = match self {
            Self::Live(path) => private_file(path)?,
            Self::Published(f) => f.try_clone().map_err(|_| IO)?,
        };
        if file_stamp(&file)? != expected {
            return Err(CHANGED);
        }
        Ok(file)
    }
}

pub fn catalog_stamp(dir: &Path) -> Result<String> {
    file_stamp(&private_file(&dir.join("library.mpx"))?)
}
pub fn lock_file(parent: &File, name: &str) -> Result<File> {
    let (dir, _chain) = state_path(parent)?;
    // Each open is exclusive and the OS releases it on process exit.
    let f = acl::create_file(&dir.join(leaf(name)?), true)?;
    let f = checked(f)?;
    acl::verify(&f)?;
    Ok(f)
}
pub fn lock(dir: &Path) -> Result<File> {
    lock_file(&state_fd(dir)?, ".mpx-writer.lock")
}

fn rename(src: &Path, dest: &Path, replace: bool) -> Result<()> {
    let (src, dest) = (wide(src)?, wide(dest)?);
    // SAFETY: both paths are terminated and pinned in the same directory.
    // WRITE_THROUGH, optionally REPLACE_EXISTING. Never allow a copy fallback.
    if unsafe { MoveFileExW(src.as_ptr(), dest.as_ptr(), 8 | u32::from(replace)) } == 0 {
        return Err(
            if io::Error::last_os_error().kind() == io::ErrorKind::AlreadyExists {
                CHANGED
            } else {
                IO
            },
        );
    }
    Ok(())
}
pub fn install(parent: &File, from: &str, to: &str) -> Result<()> {
    let (dir, _chain) = state_path(parent)?;
    let _src = private_leaf(parent, from)?;
    rename(&dir.join(leaf(from)?), &dir.join(leaf(to)?), false)
}
pub fn write_at<Guard>(
    parent: &File,
    name: &str,
    replace: bool,
    fill: impl FnOnce(&mut File) -> Result<()>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    let (dir, _chain) = state_path(parent)?;
    let dest = dir.join(leaf(name)?);
    let tmp = dir.join(format!(".mpx-{}", nonce()?));
    let mut f = acl::create_file(&tmp, false)?;
    let result = (|| {
        acl::verify(&f)?;
        fill(&mut f)?;
        f.sync_all().map_err(|_| IO)?;
        let _guard = check(parent)?;
        rename(&tmp, &dest, replace)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn publish_checked<Guard>(
    dest: &Path,
    fill: impl FnOnce(&mut File) -> Result<()>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    let dir = state_fd(dest.parent().ok_or(IO)?)?;
    write_at(
        &dir,
        dest.file_name().and_then(|v| v.to_str()).ok_or(IO)?,
        true,
        fill,
        check,
    )
}
pub fn publish_catalog<Guard>(
    dest: &Path,
    fill: impl FnOnce(&mut File) -> Result<()>,
    check: impl FnOnce(&File) -> Result<Guard>,
) -> Result<()> {
    publish_checked(dest, fill, check)
}
pub fn publish(dest: &Path, fill: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    publish_checked(dest, fill, |_| Ok(()))
}
pub fn store(dest: &Path, bytes: &[u8]) -> Result<()> {
    publish(dest, |f| f.write_all(bytes).map_err(|_| IO))
}
pub struct Root {
    pub path: PathBuf,
    pub id: String,
    _ancestors: Vec<File>,
}
impl Root {
    pub fn bind(media: &Path, expected: Option<&str>) -> Result<Self> {
        let ancestors = pin(media)?;
        let f = ancestors.last().ok_or(IO)?;
        let id = file_id(f)?;
        if final_path(f)? != media || expected.is_some_and(|s| s != id) {
            return Err(CHANGED);
        }
        Ok(Self {
            path: media.into(),
            id,
            _ancestors: ancestors,
        })
    }
    fn resolve(&self, rel: &Path) -> Result<PathBuf> {
        for component in rel.components() {
            let Component::Normal(name) = component else {
                return Err("invalid");
            };
            leaf(name.to_str().ok_or("invalid")?)?;
        }
        Ok(self.path.join(rel))
    }
    // Keep the name and metadata bound to one entry while the scanner decides
    // whether to descend, reuse a row or read a fresh snapshot.
    pub fn inspect(&self, rel: &Path) -> Result<(fs::Metadata, File)> {
        let path = self.resolve(rel)?;
        let _chain = pin(path.parent().ok_or(IO)?)?;
        let handle = OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(SHARE_READ)
            .custom_flags(DIRECTORY | NOFOLLOW)
            .open(path)
            .map_err(map_error)?;
        info(&handle)?;
        Ok((handle.metadata().map_err(|_| IO)?, handle))
    }
    fn open(&self, rel: &Path, directory: bool) -> Result<File> {
        let path = self.resolve(rel)?;
        if directory {
            return pin(&path)?.pop().ok_or(IO);
        }
        if rel.as_os_str().is_empty() {
            return Err("invalid");
        }
        let _dirs = pin(path.parent().ok_or(IO)?)?;
        checked(
            File::options()
                .read(true)
                .share_mode(SHARE_READ)
                .custom_flags(NOFOLLOW)
                .open(path)
                .map_err(map_error)?,
        )
    }
    pub fn entries(&self, rel: &Path) -> Result<Vec<String>> {
        let path = self.resolve(rel)?;
        let chain = pin(&path)?;
        let handle = chain.last().ok_or(IO)?;
        let mut names = Vec::new();
        for entry in fs::read_dir(path).map_err(|_| IO)? {
            let item = entry.map_err(|_| IO)?;
            let name = item.file_name().into_string().map_err(|_| "invalid")?;
            if name.starts_with('.') {
                continue;
            }
            let m = item.metadata().map_err(|_| IO)?;
            if m.file_attributes() & REPARSE != 0 {
                return Err(IO);
            }
            if m.is_dir() || m.is_file() {
                leaf(&name)?;
                names.push(name);
            }
        }
        if file_id(handle)? != file_id(&self.open(rel, true)?)? {
            return Err(CHANGED);
        }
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
        if file_stamp(&f)? != sig {
            return Err(CHANGED);
        }
        let value = op(&mut f);
        if file_stamp(&f)? != sig || file_stamp(&self.access(rel)?)? != sig {
            return Err(CHANGED);
        }
        value
    }
}
pub fn check_missing(root: &Root, rel: &Path) -> Result<()> {
    match root.open(rel, true) {
        Err("missing") => Ok(()),
        _ => Err(CHANGED),
    }
}

// Windows seek_read moves the cursor. Serialize and restore it even after
// short reads so the decoder and catalog digest see the original offset.
pub(crate) trait Positioned {
    fn read_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<usize>;
    fn read_exact_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<()>;
}
impl Positioned for File {
    fn read_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
        static CURSOR: Mutex<()> = Mutex::new(());
        let _guard = CURSOR.lock().map_err(|_| io::Error::other(IO))?;
        let mut f = self;
        let saved = f.stream_position()?;
        let read = f.seek_read(bytes, offset);
        f.seek(SeekFrom::Start(saved))?;
        read
    }
    fn read_exact_at(&self, mut bytes: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            let n = self.read_at(bytes, offset)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            offset = offset
                .checked_add(n as u64)
                .ok_or(io::ErrorKind::InvalidInput)?;
            bytes = &mut bytes[n..];
        }
        Ok(())
    }
}
