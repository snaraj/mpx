//! Container lifecycle and the private, line-oriented player transport.
use crate::{Engine, Result};
use std::fs::Metadata;
#[cfg(unix)]
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
#[cfg(unix)]
use std::time::Instant;

#[cfg(unix)]
mod activity;
#[cfg(any(target_os = "linux", test))]
mod metrics;
mod bootstrap;
pub(crate) mod listener;
pub(crate) use bootstrap::{collection_label, publish_catalog, resume_catalog};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(unix)]
use activity::Activity;
#[cfg(unix)]
pub(crate) use activity::stderr as report_publication;

#[cfg(not(unix))]
pub(crate) fn report_publication(line: &str) {
    // No portable nonblocking readiness check for redirected standard error.
    // A missing progress line is preferable to stalling catalog startup.
    use std::io::IsTerminal;
    if io::stderr().is_terminal() {
        let _ = io::stderr().write(line.as_bytes());
    }
}

const IO: &str = "unavailable";
const MAX_LINE: usize = 65_536;
const PENDING: &str = ".mpx-bootstrap";
// Distinct from the Python marker, which may legitimately accompany a migration.
// A leftover manifest must never authorize rebuilding a lost Rust catalog.
const INITIALIZED: &str = ".mpx-rust-initialized";
#[cfg(any(target_os = "linux", test))]
const PROBE: &str = "{\"op\":\"search\",\"after\":9223372036854775807,\"limit\":1}\n";

pub fn run(action: &str, dir: &Path) -> Result<()> {
    match action {
        #[cfg(unix)]
        "check" => check(dir).map(drop),
        #[cfg(unix)]
        "scan" => explicit_scan(dir),
        "serve" => {
            // Standalone catalogs can refer to a media root outside the volume.
            let engine = open(dir)?;
            engine.stay_ready();
            frames(
                io::stdin().lock(),
                io::stdout().lock(),
                |line| crate::transport::reply(&engine, line),
                |_, _| {},
                || false,
            )
            .map_err(|_| IO)
        }
        #[cfg(target_os = "linux")]
        "start" => linux::start(dir),
        #[cfg(target_os = "linux")]
        "proxy" => linux::proxy(dir).map_err(|_| IO),
        #[cfg(target_os = "linux")]
        "health" => {
            // The live search validates the daemon's current snapshot. Avoid
            // loading the same catalog into every readiness probe process.
            check_layout(dir)?;
            linux::health(dir).map_err(|_| IO)
        }
        #[cfg(not(target_os = "linux"))]
        "start" | "proxy" | "health" => Err(IO),
        _ => Err("invalid"),
    }
}

fn inspect(path: &Path) -> Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(IO),
    }
}

fn catalog_present(dir: &Path) -> Result<bool> {
    if inspect(&dir.join(PENDING))?.is_some() {
        return Err("changed");
    }
    match inspect(&dir.join("library.mpx"))? {
        None => Ok(false),
        Some(m) if m.is_file() && m.len() != 0 => Ok(true),
        _ => Err("invalid"),
    }
}

fn require_catalog(dir: &Path) -> Result<()> {
    if !catalog_present(dir)? {
        return Err("missing");
    }
    Ok(())
}

fn open(dir: &Path) -> Result<Engine> {
    require_catalog(dir)?;
    Engine::open(dir)
}

#[cfg(unix)]
fn check_layout(dir: &Path) -> Result<()> {
    if !inspect(&dir.join("media"))?.is_some_and(|m| m.is_dir()) {
        return Err("missing");
    }
    require_catalog(dir)?;
    crate::room::validate(dir)
}

#[cfg(unix)]
fn check(dir: &Path) -> Result<Engine> {
    check_layout(dir)?;
    let engine = Engine::open(dir)?;
    verify_source(dir, &engine)?;
    Ok(engine)
}

#[cfg(unix)]
fn verify_source(dir: &Path, engine: &Engine) -> Result<()> {
    if engine.source()? != dir.join("media") {
        return Err("changed");
    }
    Ok(())
}

// The only automatic first-use layouts are an empty mount and a staged media
// directory. Inspect names without opening a legacy database or its sidecars.
#[cfg(unix)]
fn first_scan(dir: &Path, startup: bool) -> Result<bool> {
    let mut media = false;
    let mut legacy = false;
    let mut manifest = false;
    for entry in fs::read_dir(dir).map_err(|_| IO)? {
        let entry = entry.map_err(|_| IO)?;
        let kind = entry.file_type().map_err(|_| IO)?;
        match entry.file_name().to_str().ok_or("invalid")? {
            "media" if kind.is_dir() => media = true,
            "migration.mpx" if kind.is_file() => manifest = true,
            name if kind.is_file() && bootstrap::orphan_marker(dir, name)? => {}
            name if kind.is_file()
                && (matches!(
                    name,
                    "catalog.sqlite" | "transport.sqlite" | ".mpx-initialized"
                ) || name.starts_with("catalog.sqlite-")
                    || name.starts_with("transport.sqlite-")) =>
            {
                legacy = true
            }
            _ => return Err("changed"),
        }
    }
    if legacy && !manifest {
        return Err("changed");
    }
    if !media && (!startup || legacy || manifest) {
        return Err("missing");
    }
    Ok(!media)
}

#[cfg(unix)]
fn rescan(dir: &Path, startup: bool) -> Result<Engine> {
    let media = dir.join("media");
    let pending = inspect(&dir.join(PENDING))?.is_some();
    let first = pending || !catalog_present(dir)?;
    // Startup owns this lock already. Do not take it for a normal rescan:
    // those must be able to run while the resident daemon serves readers.
    let _bootstrap = if first && !startup {
        Some(crate::storage::lock(dir)?)
    } else {
        None
    };
    if pending {
        // A marker is never permission to start over. Only a writer holding
        // the lifecycle lock may resume the exact interrupted transaction.
        bootstrap::validate_pending(dir, &media)?;
    } else if first {
        let create_media = first_scan(dir, startup)?;
        if create_media {
            DirBuilder::new()
                .mode(0o700)
                .create(&media)
                .map_err(|_| IO)?;
            sync_dir(dir)?;
        }
        bootstrap::begin(dir, &media)?;
    } else {
        // Never overwrite an unreadable or incomplete retained catalog.
        drop(check(dir)?);
    }
    // Only Linux startup passes startup=true. A retained manifest must
    // never turn a later startup or an explicit scan into a deferred scan.
    let defer = startup && first && inspect(&dir.join("migration.mpx"))?.is_some();
    if startup {
        crate::catalog::scan_at_startup(dir, &media, defer)?;
    } else {
        crate::scan(dir, &media, defer)?;
    }
    check(dir)
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<()> {
    fs::File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| IO)
}

#[cfg(unix)]
fn explicit_scan(dir: &Path) -> Result<()> {
    let started = Instant::now();
    let mut activity = Activity::new();
    activity.index_start();
    match rescan(dir, false) {
        Ok(engine) => {
            activity.index_complete(started.elapsed(), engine.count());
            Ok(())
        }
        Err(error) => {
            activity.failure("index", "storage");
            Err(error)
        }
    }
}

#[cfg(windows)]
fn sync_dir(dir: &Path) -> Result<()> {
    // Each private file is flushed and each rename is write-through on Windows.
    crate::storage::state_fd(dir).map(drop)
}

fn frames(
    input: impl BufRead,
    mut output: impl Write,
    mut reply: impl FnMut(&[u8]) -> crate::transport::Frame,
    mut delivered: impl FnMut(&[u8], &crate::transport::Frame),
    stopping: impl Fn() -> bool,
) -> io::Result<()> {
    frame_loop(input, stopping, |line, invalid| {
        let response = invalid.unwrap_or_else(|| reply(line));
        response.write(&mut output)?;
        delivered(line, &response);
        Ok(())
    })
}

// Limit the read itself. A peer that never sends a newline cannot make the
// buffer grow or force us to drain an arbitrarily long frame to resynchronize.
// Give the emitter the invalid response so it can skip dispatch but still
// account for delivery. Even the final unterminated line goes to the emitter.
fn frame_loop(
    mut input: impl BufRead,
    stopping: impl Fn() -> bool,
    mut emit: impl FnMut(&[u8], Option<crate::transport::Frame>) -> io::Result<()>,
) -> io::Result<()> {
    let mut line = Vec::new();
    while !stopping() {
        line.clear();
        let n = (&mut input)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 || stopping() {
            break;
        }
        let invalid = (n > MAX_LINE).then(|| r#"{"ok":false,"error":"invalid"}"#.into());
        emit(&line, invalid)?;
        if n > MAX_LINE {
            break;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn valid_probe(line: &[u8]) -> bool {
    use crate::json::{self, Value};
    let Some(body) = line.strip_suffix(b"\n") else {
        return false;
    };
    if line.len() > 256 || body.contains(&b'\n') {
        return false;
    }
    let expected = json::object([
        ("ok", true.into()),
        (
            "result",
            json::object([("items", Value::Array(vec![])), ("next", Value::Null)]),
        ),
    ]);
    std::str::from_utf8(line)
        .ok()
        .and_then(|s| json::parse(s).ok())
        == Some(expected)
}

// poll(2) is used for best-effort log writes on both platforms and for the
// Linux proxy. nfds_t differs between Darwin and Linux.
#[cfg(unix)]
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
#[cfg(unix)]
const OUT: i16 = 4;

#[cfg(unix)]
impl PollFd {
    fn new(fd: i32, events: i16) -> Self {
        Self {
            fd,
            events,
            revents: 0,
        }
    }
}

#[cfg(unix)]
fn wait(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    type Nfds = usize;
    #[cfg(not(target_os = "linux"))]
    type Nfds = u32;
    extern "C" {
        fn poll(fds: *mut PollFd, n: Nfds, timeout: i32) -> i32;
    }
    // SAFETY: the mutable slice supplies exactly n live pollfd records.
    if unsafe { poll(fds.as_mut_ptr(), fds.len() as Nfds, timeout_ms) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
