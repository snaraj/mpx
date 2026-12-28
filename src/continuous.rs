//! A sequence of native FLAC files feeding one signed, interleaved PCM sink.
#![forbid(unsafe_code)]

use crate::{flac, Result};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(unix, test))]
use std::{fs, io};

const IO: &str = "unavailable";
const FORMAT_CHANGED: &str = "changed";

#[cfg(unix)]
fn open_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::NotFound => "missing",
        _ => IO,
    }
}

#[cfg(windows)]
fn open(path: &Path) -> Result<flac::Decoder<File>> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = crate::storage::local(parent)?;
    let media = crate::storage::Root::bind(&dir, None)?;
    let file = media.access(Path::new(path.file_name().ok_or("invalid")?))?;
    flac::Decoder::new(file)
}

#[cfg(unix)]
fn open(path: &Path) -> Result<flac::Decoder<File>> {
    // These are explicit local file arguments. Exclude devices, links and
    // pipes, and check the descriptor we actually use for decoding.
    if !fs::symlink_metadata(path).map_err(open_error)?.is_file() {
        return Err("invalid");
    }
    let mut options = File::options();
    options.read(true);
    // A FIFO substituted between the check and open must not stall playback.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW | O_NONBLOCK, as for the local media reader.
        #[cfg(target_os = "macos")]
        options.custom_flags(0x100 | 4);
        #[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
        options.custom_flags(0o100000 | 0o4000);
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "arm", target_arch = "aarch64"))
        ))]
        options.custom_flags(0o400000 | 0o4000);
    }
    let file = options.open(path).map_err(open_error)?;
    if !file.metadata().map_err(open_error)?.is_file() {
        return Err("invalid");
    }
    flac::Decoder::new(file)
}

/// Return (sample rate in Hz, valid bits per sample, channel count) from
/// the FLAC metadata. Frame integrity is checked during streaming.
pub fn format(path: &Path) -> Result<(u32, u32, u32)> {
    Ok(open(path)?.format())
}

/// Decode in order and return the total number of sample frames per channel.
/// Each track starts its own FLAC frame numbering. Only the PCM format and
/// output sink span tracks. A failure may leave a valid prefix in the sink.
pub fn stream(paths: &[PathBuf], writer: &mut dyn Write) -> Result<u64> {
    stream_inner(paths, writer, None)
}

/// Decode into a sink already configured for (rate in Hz, valid bits, channels).
/// A file can be replaced after format() returns. Check the decoder that will
/// actually supply the samples, including the first track, before writing.
pub fn stream_matching(
    paths: &[PathBuf],
    writer: &mut dyn Write,
    expected: (u32, u32, u32),
) -> Result<u64> {
    stream_inner(paths, writer, Some(expected))
}

fn stream_inner(
    paths: &[PathBuf],
    writer: &mut dyn Write,
    mut expected: Option<(u32, u32, u32)>,
) -> Result<u64> {
    if paths.is_empty() {
        return Err("invalid");
    }
    let mut frames = 0u64;
    for path in paths {
        let track = open(path)?;
        // Compare valid bits too. For example, 20 and 24 both occupy three bytes.
        let actual = track.format();
        if actual != *expected.get_or_insert(actual) {
            return Err(FORMAT_CHANGED);
        }
        let count = flac::decode_frames(track, writer)?;
        frames = frames.checked_add(count).ok_or("range")?;
    }
    writer.flush().map_err(|_| IO)?;
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixtures(PathBuf);

    impl Fixtures {
        fn new() -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "mpx-continuous-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            }
            #[cfg(not(unix))]
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn put(&self, name: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for Fixtures {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Small, independently checksummed integer test vectors. FIRST and
    // TAIL use fixed frame numbers 0 and 1. NEXT and LAST use variable
    // sample offsets 0 and 21. All inherit the rate and depth from metadata.
    const FIRST: &[u8] = &[
        255, 248, 96, 16, 0, 15, 101, 0, 128, 0, 0, 0, 127, 255, 255, 247, 70,
    ];
    const TAIL: &[u8] = &[
        255, 248, 96, 16, 1, 0, 93, 2, 255, 255, 255, 2, 0, 0, 1, 45, 230,
    ];
    const NEXT: &[u8] = &[
        255, 249, 96, 16, 0, 20, 70, 0, 18, 52, 86, 0, 255, 255, 254, 120, 165,
    ];
    const LAST: &[u8] = &[
        255, 249, 96, 16, 21, 1, 59, 2, 0, 0, 0, 101, 67, 33, 2, 255, 255, 255, 237, 203, 170, 134,
        146,
    ];
    const MONO: &[u8] = &[255, 248, 96, 0, 0, 0, 234, 0, 0, 0, 0, 58, 123];
    const TWENTY: &[u8] = &[
        255, 248, 96, 16, 0, 0, 72, 0, 255, 255, 240, 0, 0, 1, 174, 78,
    ];
    const SIXTEEN: &[u8] = &[255, 248, 96, 16, 0, 0, 72, 0, 128, 0, 0, 127, 255, 136, 105];

    fn track(rate: u64, bits: u64, channels: u64, count: u64, frames: &[&[u8]]) -> Vec<u8> {
        let mut data = vec![0; 42];
        data[..8].copy_from_slice(b"fLaC\x80\0\0\x22");
        data[9] = 16;
        data[11] = if frames.first() == Some(&NEXT) {
            21
        } else {
            16
        };
        let packed = rate << 44 | (channels - 1) << 41 | (bits - 1) << 36 | count;
        data[18..26].copy_from_slice(&packed.to_be_bytes());
        for frame in frames {
            data.extend_from_slice(frame);
        }
        data
    }

    #[derive(Default)]
    struct Sink {
        bytes: Vec<u8>,
        flushes: usize,
        fail_flush: bool,
    }

    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            assert_eq!(self.flushes, 0);
            // Short writes can even split a 24-bit sample.
            let n = data.len().min(2);
            self.bytes.extend_from_slice(&data[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.fail_flush {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn exact_boundaries_across_short_tails_unknown_totals_and_repeats() {
        let dir = Fixtures::new();
        let a = dir.put("a", &track(44100, 24, 2, 17, &[FIRST, TAIL]));
        let b = dir.put("b", &track(44100, 24, 2, 0, &[NEXT, LAST]));
        assert_eq!(format(&a), Ok((44100, 24, 2)));
        assert_eq!(format(&b), Ok((44100, 24, 2)));
        let mut sink = Sink::default();
        assert_eq!(stream(&[a.clone(), b, a], &mut sink), Ok(17 + 23 + 17));
        assert_eq!(sink.flushes, 1);

        let mut fixed = [0, 0, 128, 255, 255, 127].repeat(16);
        fixed.extend([255, 255, 255, 1, 0, 0]); // one-frame tail
        let mut variable = [0x56, 0x34, 0x12, 254, 255, 255].repeat(21);
        variable.extend([0, 0, 0, 255, 255, 255, 0x21, 0x43, 0x65, 0xaa, 0xcb, 0xed]);
        assert_eq!(sink.bytes, [&fixed[..], &variable, &fixed].concat());
    }

    #[test]
    fn replaced_first_track_must_match_the_configured_sink_before_any_write() {
        let dir = Fixtures::new();
        let path = dir.put("first", &track(44100, 24, 2, 16, &[FIRST]));
        let configured = format(&path).unwrap();
        let paths = std::slice::from_ref(&path);
        for replacement in [
            track(48000, 24, 2, 16, &[FIRST]),
            // Both encodings occupy six bytes per stereo sample frame.
            track(44100, 20, 2, 1, &[TWENTY]),
            track(44100, 24, 1, 1, &[MONO]),
        ] {
            fs::rename(dir.put("replacement", &replacement), &path).unwrap();
            let mut sink = Sink::default();
            assert_eq!(
                stream_matching(paths, &mut sink, configured),
                Err("changed")
            );
            assert!(sink.bytes.is_empty());
            assert_eq!(sink.flushes, 0);

            // The replacement is valid when the sink matches its actual format.
            let actual = format(&path).unwrap();
            let frames = stream_matching(paths, &mut sink, actual).unwrap();
            let stride = actual.1.div_ceil(8) * actual.2;
            assert_eq!(sink.bytes.len() as u64, frames * u64::from(stride));
            assert_eq!(sink.flushes, 1);
        }
    }

    #[test]
    fn configured_sink_stays_fixed_after_the_first_track() {
        let dir = Fixtures::new();
        let a = dir.put("a", &track(44100, 16, 2, 1, &[SIXTEEN]));
        let b = dir.put("b", &track(48000, 16, 2, 1, &[SIXTEEN]));
        let configured = format(&a).unwrap();
        let mut sink = Sink::default();
        assert_eq!(stream_matching(&[], &mut sink, configured), Err("invalid"));
        assert_eq!(
            stream_matching(&[a.clone(), a, b], &mut sink, configured),
            Err("changed")
        );
        assert_eq!(sink.bytes, [0, 128, 255, 127].repeat(2));
        assert_eq!(sink.flushes, 0);
    }

    #[test]
    fn incompatible_tracks_are_valid_separately_but_write_no_bytes_at_a_transition() {
        let dir = Fixtures::new();
        let a = dir.put("a", &track(44100, 24, 2, 16, &[FIRST]));
        for (rate, bits, channels, frame) in [
            (48000, 24, 2, FIRST),
            (44100, 24, 1, MONO),
            (44100, 16, 2, SIXTEEN),
            (44100, 20, 2, TWENTY),
        ] {
            let count = if frame == FIRST { 16 } else { 1 };
            let b = dir.put("b", &track(rate, bits, channels, count, &[frame]));
            assert_eq!(format(&b), Ok((rate as u32, bits as u32, channels as u32)));
            let mut alone = Vec::new();
            assert_eq!(stream(std::slice::from_ref(&b), &mut alone), Ok(count));
            if bits == 20 {
                assert_eq!(alone, [255, 255, 255, 1, 0, 0]);
            }
            let mut bytes = Vec::new();
            assert_eq!(
                stream(&[a.clone(), b, a.clone()], &mut bytes),
                Err("changed")
            );
            assert_eq!(bytes, [0, 0, 128, 255, 255, 127].repeat(16));
        }
    }

    #[test]
    fn corrupt_or_truncated_frame_stops_before_its_samples_and_the_next_file() {
        let dir = Fixtures::new();
        let a = dir.put("a", &track(44100, 24, 2, 16, &[FIRST]));
        let mut bad = track(44100, 24, 2, 17, &[FIRST, TAIL]);
        *bad.last_mut().unwrap() ^= 1;
        for data in [
            bad.clone(),
            bad[..bad.len() - 1].to_vec(),
            track(44100, 24, 2, 18, &[FIRST, TAIL]),
            track(44100, 24, 2, 0, &[FIRST, FIRST]),
        ] {
            let b = dir.put("b", &data);
            let mut bytes = Vec::new();
            assert_eq!(
                stream(&[a.clone(), b, a.clone()], &mut bytes),
                Err("invalid")
            );
            assert_eq!(bytes, [0, 0, 128, 255, 255, 127].repeat(32));
        }
    }

    #[test]
    fn invalid_inputs_are_rejected_without_touching_the_sink() {
        let dir = Fixtures::new();
        let mut sink = Sink::default();
        assert_eq!(stream(&[], &mut sink), Err("invalid"));
        assert_eq!(stream(&[dir.0.join("absent")], &mut sink), Err("missing"));
        assert_eq!(
            stream(std::slice::from_ref(&dir.0), &mut sink),
            Err("invalid")
        );
        for data in [
            b"wrong container".to_vec(),
            track(0, 24, 2, 16, &[FIRST]),
            track(44100, 3, 2, 16, &[FIRST]),
            track(44100, 24, 2, 0, &[]),
        ] {
            let path = dir.put("a", &data);
            assert_eq!(format(&path), Err("invalid"));
            assert_eq!(stream(&[path], &mut sink), Err("invalid"));
        }
        assert!(sink.bytes.is_empty());
        assert_eq!(sink.flushes, 0);
    }

    #[test]
    fn sink_failures_propagate_at_the_join_and_at_final_flush() {
        let dir = Fixtures::new();
        let a = dir.put("a", &track(96000, 16, 2, 1, &[SIXTEEN]));
        let mut short = [0; 4];
        assert_eq!(
            stream(&[a.clone(), a.clone()], &mut &mut short[..]),
            Err(IO)
        );
        assert_eq!(short, [0, 128, 255, 127]);
        let mut sink = Sink {
            fail_flush: true,
            ..Sink::default()
        };
        assert_eq!(stream(&[a.clone(), a], &mut sink), Err(IO));
        assert_eq!(sink.bytes, [0, 128, 255, 127].repeat(2));
        assert_eq!(sink.flushes, 1);
    }
}
