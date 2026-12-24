//! Local folder onboarding for an unconfigured app. The web view never
//! receives a filesystem capability or a choice of index directory.
use super::objc::*;
use crate::{scan, storage, Result};
use std::ffi::{c_char, CString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

fn prepare(dir: &Path, selection: &Path) -> Result<()> {
    let media = selection.canonicalize().map_err(|_| "missing")?;
    if media.parent().is_none()
        || !media.is_dir()
        || dir.starts_with(&media)
        || media.starts_with(dir)
        || dir.try_exists().map_err(|_| storage::IO)?
    {
        return Err("invalid");
    }
    // Publish only a complete index. No failed first scan can strand
    // the next launch on a partially initialized library.
    let stage = dir.with_extension(format!("building-{}", std::process::id()));
    if media.starts_with(&stage) {
        return Err("invalid");
    }
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&stage)
        .map_err(|_| storage::IO)?;
    scan(&stage, &media, true)?;
    let from = CString::new(stage.as_os_str().as_bytes()).map_err(|_| storage::IO)?;
    let to = CString::new(dir.as_os_str().as_bytes()).map_err(|_| storage::IO)?;
    extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    }
    // SAFETY: both C strings live through this synchronous Darwin call.
    // RENAME_EXCL refuses a target created while the scan was running.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), 4) } != 0 {
        return Err(storage::IO);
    }
    Ok(())
}

pub(crate) fn folder() -> Result<Option<PathBuf>> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("missing")?);
    let parent = home.join("Library/Application Support");
    if !parent.is_absolute() || parent.canonicalize().map_err(|_| storage::IO)? != parent {
        return Err(storage::IO);
    }
    let dir = parent.join("MPX Local Library");
    if dir.try_exists().map_err(|_| storage::IO)? {
        storage::subdir(&dir)?;
        return Ok(Some(dir));
    }
    // SAFETY: Cocoa owns the panel and URLs in the main thread pool.
    // Only the chosen path crosses to the worker.
    unsafe {
        if pthread_main_np() == 0 {
            return Err("unavailable");
        }
        pool(|| {
            let app = application();
            msg!(Bool,app,c"setActivationPolicy:",isize=>0);
            msg!((),app,c"activateIgnoringOtherApps:",Bool=>YES);
            let panel = msg!(Id, class(c"NSOpenPanel"), c"openPanel");
            msg!((),panel,c"setCanChooseFiles:",Bool=>NO);
            msg!((),panel,c"setCanChooseDirectories:",Bool=>YES);
            msg!((),panel,c"setAllowsMultipleSelection:",Bool=>NO);
            msg!((),panel,c"setCanCreateDirectories:",Bool=>NO);
            msg!((),panel,c"setPrompt:",Id=>string("Open collection"));
            msg!((),panel,c"setMessage:",Id=>string("Choose your music folder. MPX keeps a separate index and leaves your files untouched."));
            if msg!(isize, panel, c"runModal") != 1 {
                return Ok(None);
            }
            let url = msg!(Id, panel, c"URL");
            if msg!(Bool, url, c"isFileURL") != YES {
                return Err("invalid");
            }
            let media = PathBuf::from(text(msg!(Id, url, c"path"), 4096).ok_or("invalid")?);
            let target = dir.clone();
            let job = std::thread::spawn(move || prepare(&target, &media));
            let busy = msg!(Id, class(c"NSAlert"), c"new");
            msg!((),busy,c"setMessageText:",Id=>string("Opening your collection…"));
            msg!((),busy,c"setInformativeText:",Id=>string("Reading the artwork and track information. Large folders may take a few minutes."));
            let button = msg!(Id,busy,c"addButtonWithTitle:",Id=>string("OK"));
            msg!((),button,c"setHidden:",Bool=>YES);
            let window = msg!(Id, busy, c"window");
            msg!((), window, c"center");
            msg!((),window,c"makeKeyAndOrderFront:",Id=>NIL);
            let loop_ = msg!(Id, class(c"NSRunLoop"), c"currentRunLoop");
            while !job.is_finished() {
                pool(|| {
                    let until =
                        msg!(Id,class(c"NSDate"),c"dateWithTimeIntervalSinceNow:",f64=>0.05);
                    msg!((),loop_,c"runUntilDate:",Id=>until);
                });
            }
            msg!((),window,c"orderOut:",Id=>NIL);
            objc_release(busy);
            job.join().map_err(|_| storage::IO)??;
            Ok(Some(dir))
        })
    }
}

pub(crate) fn unavailable() {
    // SAFETY: this is only called on the main thread, before starting WebKit.
    unsafe {
        pool(|| {
            let _app = application();
            let alert = msg!(Id, class(c"NSAlert"), c"new");
            msg!((),alert,c"setMessageText:",Id=>string("Unable to open the collection"));
            msg!((),alert,c"setInformativeText:",Id=>string("Check that your music folder is connected and readable, and that there is enough disk space for the index. Then reopen MPX."));
            msg!(isize, alert, c"runModal");
            objc_release(alert);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_nested_state_and_reuse_of_existing_data() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("mpx-onboard-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let media = root.join("music");
        std::fs::create_dir(&media).unwrap();
        let state = root.join("index");
        assert!(prepare(&media.join("inside"), &media).is_err());
        assert!(!media.join("inside").exists());
        assert!(prepare(&root, &media).is_err());
        assert!(prepare(&state, &root.join("missing")).is_err());
        assert!(!state.exists());
        prepare(&state, &media).unwrap();
        assert!(state.join("library.mpx").is_file());
        assert!(prepare(&state, &media).is_err());
        assert_eq!(
            crate::Engine::open(&state).unwrap().source().unwrap(),
            media
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
