//! Add an edited copy to an already selected local library. Only the digest
//! and a catalog audio suffix cross from the upload into the media namespace.
use super::intake::EXTENSIONS;
use crate::{
    codec::digest,
    storage::{identity, nonce, signature, CHANGED, IO},
    Result,
};
use std::{
    ffi::{c_char, c_int, CStr, CString},
    fs::{File, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Seek},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Component, Path},
};

// Darwin. Use no-follow on every lookup, including ancestors of the root.
// NONBLOCK prevents a pre-existing FIFO from hanging a verification read.
const DIRECTORY: c_int = 0x0010_0000;
const NOFOLLOW_ANY: c_int = 0x2000_0000;
const FLAGS: c_int = 0x0100_0000 | 0x100 | 4; // CLOEXEC, NOFOLLOW, NONBLOCK
const CREATE: c_int = 2 | 0x200 | 0x800; // RDWR, CREAT, EXCL
const RENAME_EXCL: u32 = 4;
const IMPORTS: &CStr = c"MPX Imports";

extern "C" {
    fn geteuid() -> u32;
    fn mkdirat(dir: c_int, name: *const c_char, mode: u16) -> c_int;
    fn openat(dir: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn renameatx_np(
        old: c_int,
        from: *const c_char,
        new: c_int,
        to: *const c_char,
        flags: u32,
    ) -> c_int;
    fn unlinkat(dir: c_int, name: *const c_char, flags: c_int) -> c_int;
}

fn open_at(dir: &File, name: &CStr, flags: c_int) -> io::Result<File> {
    // SAFETY: the descriptor and NUL-terminated leaf outlive the call.
    // The mode argument is promoted to int for Darwin's variadic openat.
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
    // SAFETY: this is the sole owner of the newly opened descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn stat(file: &File) -> Result<Metadata> {
    file.metadata().map_err(|_| IO)
}

fn root(source: &Path) -> Result<File> {
    if !source.is_absolute()
        || source.parent().is_none()
        || source.components().any(|c| c == Component::ParentDir)
    {
        return Err("invalid");
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(DIRECTORY | NOFOLLOW_ANY)
        .open(source)
        .map_err(|_| IO)
}

fn imports(parent: &File) -> Result<File> {
    let dir = open_at(parent, IMPORTS, DIRECTORY).map_err(|_| IO)?;
    let m = stat(&dir)?;
    // Never change ownership or permissions on an existing directory.
    if !m.is_dir()
        || m.dev() != stat(parent)?.dev()
        || m.uid() != unsafe { geteuid() }
        || m.mode() & 0o022 != 0
    {
        return Err(IO);
    }
    Ok(dir)
}

// Bound every pass by the original size, including when a file grows.
// A short read, truncation or concurrent edit cannot yield a usable key.
fn hash(file: &mut File, before: &Metadata) -> Result<String> {
    file.rewind().map_err(|_| IO)?;
    let mut reader = file.take(before.len());
    let key = digest(&mut reader).map_err(|_| IO)?;
    if reader.limit() != 0 || signature(before) != signature(&stat(file)?) {
        return Err(CHANGED);
    }
    Ok(key)
}

fn single(file: &File) -> Result<Metadata> {
    let m = stat(file)?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(IO);
    }
    Ok(m)
}

fn check_leaf(dir: &File, name: &CStr, expected: &Metadata) -> Result<()> {
    let file = open_at(dir, name, 0).map_err(|_| CHANGED)?;
    if signature(&single(&file)?) != signature(expected) {
        return Err(CHANGED);
    }
    Ok(())
}

fn existing(dir: &File, name: &CStr, key: &str, size: u64) -> Result<bool> {
    let mut file = match open_at(dir, name, 0) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(IO),
    };
    let m = single(&file)?;
    if m.len() != size || hash(&mut file, &m)? != key {
        return Err(CHANGED);
    }
    check_leaf(dir, name, &m)?;
    Ok(true)
}

fn same_dir(current: File, pinned: &File) -> Result<()> {
    if identity(&stat(&current)?) != identity(&stat(pinned)?) {
        return Err(CHANGED);
    }
    Ok(())
}

fn install(
    dir: &File,
    name: &CStr,
    file: &mut File,
    input: &Metadata,
    key: &str,
    attached: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let tmp = CString::new(format!(".mpx-{}.tmp", nonce()?)).map_err(|_| IO)?;
    let mut copy = open_at(dir, &tmp, CREATE).map_err(|_| IO)?;
    let mut published = false;
    let result = (|| {
        file.rewind().map_err(|_| IO)?;
        if io::copy(&mut file.take(input.len()), &mut copy).map_err(|_| IO)? != input.len()
            || signature(&stat(file)?) != signature(input)
        {
            return Err(CHANGED);
        }
        copy.sync_all().map_err(|_| IO)?;
        let m = single(&copy)?;
        if m.len() != input.len() || hash(&mut copy, &m)? != key {
            return Err(CHANGED);
        }
        attached()?;
        check_leaf(dir, &tmp, &m)?;
        let fd = dir.as_raw_fd();
        // SAFETY: both names are generated leaves on the same pinned
        // directory. RENAME_EXCL never replaces a racing destination.
        if unsafe { renameatx_np(fd, tmp.as_ptr(), fd, name.as_ptr(), RENAME_EXCL) } != 0 {
            if io::Error::last_os_error().kind() == ErrorKind::AlreadyExists
                && existing(dir, name, key, input.len())?
            {
                return Ok(());
            }
            return Err(IO);
        }
        published = true;
        // Rename can update ctime. Compare the live descriptor to its new name.
        check_leaf(dir, name, &single(&copy)?)
    })();
    if !published {
        // Fail closed on an ambiguous staging name. Never clean up a
        // destination, even on a post-rename error or a failed fsync.
        check_leaf(dir, &tmp, &single(&copy)?)?;
        // SAFETY: the pinned directory and verified leaf are still live.
        if unsafe { unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0) } != 0 {
            return Err(IO);
        }
    }
    result
}

pub(super) fn local(source: &Path, file: &mut File, suffix: &str) -> Result<()> {
    if !suffix
        .strip_prefix('.')
        .is_some_and(|ext| EXTENSIONS.contains(&ext))
    {
        return Err("invalid");
    }
    let input = stat(file)?;
    // The private input may already have been unlinked by its creator.
    if !input.is_file() || input.nlink() > 1 || input.len() == 0 {
        return Err("invalid");
    }
    let parent = root(source)?;
    let key = hash(file, &input)?;
    let name = CString::new(format!("{key}{suffix}")).map_err(|_| IO)?;
    same_dir(root(source)?, &parent)?;
    // SAFETY: this creates only the constant leaf under the pinned root.
    if unsafe { mkdirat(parent.as_raw_fd(), IMPORTS.as_ptr(), 0o700) } != 0
        && io::Error::last_os_error().kind() != ErrorKind::AlreadyExists
    {
        return Err(IO);
    }
    let dir = imports(&parent)?;
    let attached = || {
        same_dir(root(source)?, &parent)?;
        same_dir(imports(&parent)?, &dir)
    };
    if !existing(&dir, &name, &key, input.len())? {
        install(&dir, &name, file, &input, &key, attached)?;
    }
    dir.sync_all().map_err(|_| IO)?;
    parent.sync_all().map_err(|_| IO)?;
    attached()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog_tests::flac, codec::sha256};
    use std::{
        fs::{self, DirBuilder},
        io::Write,
        os::unix::fs::{symlink, DirBuilderExt},
        path::PathBuf,
        sync::Barrier,
    };

    struct Library(PathBuf);
    impl Library {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("mpx-publish-{}", nonce().unwrap()));
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            fs::create_dir(path.join("media")).unwrap();
            Self(path)
        }
        fn media(&self) -> PathBuf {
            self.0.join("media")
        }
        fn dir(&self) -> PathBuf {
            self.media().join("MPX Imports")
        }
        fn target(&self, bytes: &[u8]) -> PathBuf {
            self.dir().join(format!("{}.flac", sha256(bytes)))
        }
        fn stage(&self, bytes: &[u8]) -> File {
            let path = self.0.join(nonce().unwrap());
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            fs::remove_file(path).unwrap();
            file.write_all(bytes).unwrap();
            file // anonymous, positioned at EOF like an edited upload
        }
    }
    impl Drop for Library {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn additive_edits_and_verified_retry() {
        let lib = Library::new();
        let original = flac(&["TITLE=original"], true);
        let edited = flac(&["TITLE=edited"], true);
        let source = lib.media().join("original.flac");
        fs::write(&source, &original).unwrap();
        let mut file = lib.stage(&edited);
        local(&lib.media(), &mut file, ".flac").unwrap();
        let target = lib.target(&edited);
        let before = target.metadata().unwrap();
        assert_eq!(before.mode() & 0o077, 0);
        assert_eq!(before.nlink(), 1);
        assert_eq!(lib.dir().metadata().unwrap().mode() & 0o077, 0);
        local(&lib.media(), &mut file, ".flac").unwrap();
        assert_eq!(signature(&before), signature(&target.metadata().unwrap()));
        local(&lib.media(), &mut lib.stage(&original), ".flac").unwrap();
        assert_eq!(fs::read(target).unwrap(), edited);
        assert_eq!(fs::read(lib.target(&original)).unwrap(), original);
        assert_eq!(fs::read(source).unwrap(), original);
        assert_eq!(fs::read_dir(lib.dir()).unwrap().count(), 2);
        let index = lib.0.join("index");
        crate::storage::subdir(&index).unwrap();
        assert_eq!(crate::scan(&index, &lib.media(), false), Ok(3));
    }

    #[test]
    fn suffix_and_input_rejections_leave_no_directory() {
        let lib = Library::new();
        let mut file = lib.stage(&flac(&[], false));
        for suffix in [
            "",
            ".",
            "flac",
            ".FLAC",
            ".flac/../x",
            ".mp3\0",
            ".txt",
            ".wav.tmp",
        ] {
            assert_eq!(local(&lib.media(), &mut file, suffix), Err("invalid"));
        }
        assert!(local(&lib.media(), &mut lib.stage(&[]), ".flac").is_err());
        assert!(local(&lib.media(), &mut File::open(lib.media()).unwrap(), ".flac").is_err());
        assert!(!lib.dir().exists());
    }

    #[test]
    fn reject_linked_root_ancestors_and_import_directory() {
        let lib = Library::new();
        let mut file = lib.stage(&flac(&[], false));
        let alias = lib.0.join("alias");
        symlink(&lib.0, &alias).unwrap();
        assert!(local(&alias.join("media"), &mut file, ".flac").is_err());
        assert!(!lib.dir().exists());
        let outside = lib.0.join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, lib.dir()).unwrap();
        assert!(local(&lib.media(), &mut file, ".flac").is_err());
        assert!(lib.dir().is_symlink());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }

    #[test]
    fn no_overwrite_even_for_equal_length_or_linked_matches() {
        let lib = Library::new();
        let bytes = flac(
            &[&format!("COMMENT={}", "x".repeat(65536)), "TITLE=A"],
            false,
        );
        let mut file = lib.stage(&bytes);
        let target = lib.target(&bytes);
        DirBuilder::new().mode(0o700).create(lib.dir()).unwrap();
        let mut wrong = bytes.clone();
        *wrong.last_mut().unwrap() = b'B';
        fs::write(&target, &wrong).unwrap();
        assert_eq!(local(&lib.media(), &mut file, ".flac"), Err(CHANGED));
        assert_eq!(fs::read(&target).unwrap(), wrong);
        fs::remove_file(&target).unwrap();
        let outside = lib.0.join("other.flac");
        fs::write(&outside, &bytes).unwrap();
        symlink(&outside, &target).unwrap();
        assert!(local(&lib.media(), &mut file, ".flac").is_err());
        assert!(target.is_symlink());
        fs::remove_file(&target).unwrap();
        fs::hard_link(&outside, &target).unwrap();
        assert!(local(&lib.media(), &mut file, ".flac").is_err());
        assert_eq!(outside.metadata().unwrap().nlink(), 2);
        assert_eq!(fs::read(outside).unwrap(), bytes);
        assert_eq!(fs::read_dir(lib.dir()).unwrap().count(), 1);
    }

    #[test]
    fn late_conflict_and_replaced_scratch_never_remove_other_files() {
        let lib = Library::new();
        DirBuilder::new().mode(0o700).create(lib.dir()).unwrap();
        let dir = imports(&root(&lib.media()).unwrap()).unwrap();
        let bytes = flac(&["TITLE=A"], false);
        let other = flac(&["TITLE=B"], false);
        let key = sha256(&bytes);
        let name = CString::new(format!("{key}.flac")).unwrap();
        let mut file = lib.stage(&bytes);
        let input = stat(&file).unwrap();
        let target = lib.target(&bytes);
        let scratch = || {
            let entry = fs::read_dir(lib.dir()).unwrap().next().unwrap().unwrap();
            assert!(entry.file_name().to_str().unwrap().starts_with(".mpx-"));
            assert_eq!(entry.path().extension().unwrap(), "tmp");
            entry.path()
        };

        let result = install(&dir, &name, &mut file, &input, &key, || {
            assert_eq!(fs::read(scratch()).unwrap(), bytes);
            fs::write(&target, &other).unwrap();
            Ok(())
        });
        assert_eq!(result, Err(CHANGED));
        assert_eq!(fs::read(&target).unwrap(), other);
        assert_eq!(fs::read_dir(lib.dir()).unwrap().count(), 1);
        fs::remove_file(&target).unwrap();

        let result = install(&dir, &name, &mut file, &input, &key, || {
            let path = scratch();
            fs::rename(&path, lib.0.join("moved")).unwrap();
            fs::write(path, &other).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(scratch()).unwrap(), other);
    }

    #[test]
    fn concurrent_imports_converge_without_staging_debris() {
        let lib = Library::new();
        let bytes = flac(&[&format!("COMMENT={}", "x".repeat(65536))], false);
        let start = Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut file = lib.stage(&bytes);
                    start.wait();
                    local(&lib.media(), &mut file, ".flac").unwrap();
                });
            }
        });
        assert_eq!(fs::read(lib.target(&bytes)).unwrap(), bytes);
        assert_eq!(fs::read_dir(lib.dir()).unwrap().count(), 1);
    }
}
