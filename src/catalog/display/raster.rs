//! Offline macOS adapter for the trusted, single-process tools/display.swift.
#![forbid(unsafe_code)]

use super::{size, Result, BAD};
use std::{
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

type Raster = (usize, usize, Vec<u8>);
const TIMEOUT: Duration = Duration::from_secs(10);

/// Configure once from a trusted, immutable installation. The publisher
/// verifies the binary and protects its parent directories against replacement.
/// Never derive this path from a recording, catalog, request or environment.
pub struct Decoder(PathBuf);

impl Decoder {
    pub fn new(helper: &Path) -> Result<Self> {
        if !helper.is_absolute() {
            return Err(BAD);
        }
        let file = helper.symlink_metadata().map_err(|_| BAD)?;
        if !file.is_file() || file.mode() & 0o6022 != 0 || file.mode() & 0o111 == 0 {
            return Err(BAD);
        }
        Ok(Self(helper.to_owned()))
    }

    /// Supply as the callback to display::prepare, off the playback worker.
    /// The publisher separately limits parallel decodes and verifies provenance.
    pub fn decode(&self, encoded: &[u8], current: impl FnMut() -> bool) -> Result<Raster> {
        run(Command::new(&self.0), encoded, TIMEOUT, current)
    }
}

fn frame(mut output: impl Read) -> Result<Raster> {
    let mut header = [0; 4];
    output.read_exact(&mut header).map_err(|_| BAD)?;
    let [a, b, c, d] = header;
    let width = usize::from(u16::from_be_bytes([a, b]));
    let height = usize::from(u16::from_be_bytes([c, d]));
    let mut rgb = vec![0; size(width, height)?];
    output.read_exact(&mut rgb).map_err(|_| BAD)?;
    // Probe EOF without buffering any excess, even for a full 128px square.
    if output.read(&mut [0]).map_err(|_| BAD)? != 0 {
        return Err(BAD);
    }
    Ok((width, height, rgb))
}

// Drop inside the scope, before it joins either pipe worker. The trusted
// helper never spawns descendants, so termination closes both child pipe ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn run(
    mut command: Command,
    encoded: &[u8],
    timeout: Duration,
    mut current: impl FnMut() -> bool,
) -> Result<Raster> {
    if !current() || encoded.is_empty() || encoded.len() > 2 << 20 {
        return Err(BAD);
    }
    let deadline = Instant::now() + timeout;
    thread::scope(|scope| {
        let mut child = Running(
            command
                .env_clear()
                .current_dir("/")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| BAD)?,
        );
        let mut input = child.0.stdin.take().ok_or(BAD)?;
        let output = child.0.stdout.take().ok_or(BAD)?;
        let writer = thread::Builder::new()
            .spawn_scoped(scope, move || input.write_all(encoded))
            .map_err(|_| BAD)?;
        let reader = thread::Builder::new()
            .spawn_scoped(scope, move || frame(output))
            .map_err(|_| BAD)?;

        loop {
            if !current() || Instant::now() >= deadline {
                return Err(BAD);
            }
            if let Some(status) = child.0.try_wait().map_err(|_| BAD)? {
                if !status.success() {
                    return Err(BAD);
                }
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        writer.join().map_err(|_| BAD)?.map_err(|_| BAD)?;
        let raster = reader.join().map_err(|_| BAD)??;
        if !current() || Instant::now() >= deadline {
            return Err(BAD);
        }
        Ok(raster)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_frame() {
        assert!(Decoder::new(Path::new("display-raster")).is_err());
        assert!(Decoder::new(Path::new("/")).is_err());
        for bad in [
            &[][..],
            &[0, 1, 0],
            &[0, 0, 0, 1],
            &[0, 1, 0, 129],
            &[1, 0, 0, 1],
            &[0, 1, 0, 1, 1, 2],
            &[0, 1, 0, 1, 1, 2, 3, 4],
        ] {
            assert!(frame(bad).is_err());
        }
        let mut bytes = vec![0, 128, 0, 128];
        bytes.resize(49_156, 42);
        assert_eq!(frame(&bytes[..]), Ok((128, 128, vec![42; 49_152])));
        bytes.push(0);
        assert!(frame(&bytes[..]).is_err());
    }

    #[test]
    #[ignore = "run separately from tests that depend on pipe EOF"]
    fn pipe_lifecycle() {
        // System fixtures only. Production always launches the configured
        // helper with no arguments. An echo must see EOF to exit successfully.
        let echo = Command::new("/bin/cat");
        let bytes = [0, 1, 0, 1, 11, 22, 33];
        assert_eq!(
            run(echo, &bytes, TIMEOUT, || true),
            Ok((1, 1, vec![11, 22, 33]))
        );
        let mut fail = Command::new("/bin/cat");
        fail.arg("-").arg("/dev/null/missing");
        assert!(run(fail, &bytes, TIMEOUT, || true).is_err());

        // No output and no input consumption. The larger input also fills
        // the stdin pipe. Killing and reaping must unblock both workers.
        let full = vec![0; 2 << 20];
        let mut cancelled = Command::new("/bin/sleep");
        cancelled.arg("5");
        let mut checks = 0;
        let started = Instant::now();
        assert!(run(cancelled, &full, TIMEOUT, || {
            checks += 1;
            checks < 3
        })
        .is_err());
        assert_eq!(checks, 3);
        assert!(started.elapsed() < Duration::from_secs(4));
        for input in [&bytes[..], &full[..]] {
            let mut hung = Command::new("/bin/sleep");
            hung.arg("5");
            let start = Instant::now();
            let limit = Duration::from_millis(100);
            assert!(run(hung, input, limit, || true).is_err());
            assert!(start.elapsed() >= limit && start.elapsed() < Duration::from_secs(4));
        }
    }
}
