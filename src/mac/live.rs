//! Five minutes of new events to a reader selected by the person launching MPX.
//! Only the Cocoa owner of a verified frame can start or stop a session.
//! One nonblocking write per row, no file, network, retry or reader commands.
use std::{
    fs::File,
    io::Write,
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::{FileTypeExt, MetadataExt},
    },
    time::{Duration, Instant, SystemTime},
};

const LIMIT: Duration = Duration::from_secs(300);
const MAX_ROWS: u32 = 4096;

// The web side sends indices, never raw event text or library values.
const STAGES: &[&str] = &[
    "play.requested",
    "play.active",
    "play.paused",
    "play.ended",
    "play.cancelled",
    "play.blocked",
    "play.failed",
    "control.sent",
    "control.reply",
    "control.failed",
    "catalog.scan",
    "catalog.scanned",
    "catalog.begin",
    "catalog.ready",
    "catalog.failed",
    "catalog.cancelled",
    "prepare.begin",
    "prepare.ready",
    "prepare.changed",
    "prepare.failed",
    "prepare.cancelled",
    "range.sent",
    "range.received",
    "range.more",
    "range.ready",
    "range.limited",
    "range.failed",
    "decode.pcm",
    "decode.failed",
    "queue.wait",
    "queue.read_wait",
    "queue.refill",
    "output.open",
    "output.running",
    "output.submitted",
    "output.interrupted",
    "output.failed",
    "media.open",
    "media.started",
    "media.denied",
    "media.failed",
    "media.retry",
];

pub(super) struct Feed {
    output: File,
    owner: usize,
    started: Instant,
    wall: SystemTime,
    seq: u32,
    ms: u32,
}

fn field(raw: &str) -> Option<u32> {
    if raw.len() > 6 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

impl Feed {
    pub(super) fn inherited() -> Option<Self> {
        let stdout = std::io::stdout();
        let copy = stdout.as_fd().try_clone_to_owned().ok()?;
        Self::pipe(File::from(copy))
    }

    fn pipe(output: File) -> Option<Self> {
        let meta = output.metadata().ok()?;
        if !meta.file_type().is_fifo() || meta.nlink() != 0 {
            return None;
        }
        // Darwin F_GETFL, F_SETFL, O_NONBLOCK. Standard output and this
        // duplicate share status flags. Never combine with desktop events.
        extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        let fd = output.as_raw_fd();
        let flags = unsafe { fcntl(fd, 3) };
        if flags < 0 || flags & 3 != 1 || unsafe { fcntl(fd, 4, flags | 4) } < 0 {
            return None;
        }
        Some(Self {
            output,
            owner: 0,
            started: Instant::now(),
            wall: SystemTime::now(),
            seq: 0,
            ms: 0,
        })
    }

    pub(super) fn available(&self) -> bool {
        self.owner == 0
    }
    pub(super) fn owns(&self, view: usize) -> bool {
        view != 0 && view == self.owner
    }
    pub(super) fn begin(&mut self, view: usize) -> bool {
        if !self.available() || view == 0 {
            return false;
        }
        self.owner = view;
        self.started = Instant::now();
        self.wall = SystemTime::now();
        self.send(0, "live.begin")
    }
    pub(super) fn expired(&self) -> bool {
        !self.available()
            && (self.started.elapsed() >= LIMIT || !matches!(self.wall.elapsed(),Ok(t) if t<LIMIT))
    }
    fn send(&mut self, op: u32, stage: &'static str) -> bool {
        let line = format!(
            "{{\"v\":1,\"src\":\"client\",\"seq\":{},\"ms\":{},\"op\":{},\"event\":\"{}\"}}\n",
            self.seq, self.ms, op, stage
        );
        // Smaller than PIPE_BUF. A slow reader cannot accumulate a backlog
        // in the player. Treat even an interrupted write as an incomplete feed.
        if line.len() > 512 || self.output.write(line.as_bytes()).ok() != Some(line.len()) {
            return false;
        }
        self.seq += 1;
        true
    }
    fn row(&mut self, line: &str) -> Option<()> {
        let mut fields = line.split(',');
        let ms = field(fields.next()?)?;
        let op = field(fields.next()?)?;
        let stage = STAGES.get(field(fields.next()?)? as usize)?;
        if fields.next().is_some()
            || ms < self.ms
            || ms >= 300_000
            || op == 0
            || op > MAX_ROWS
            || self.seq > MAX_ROWS
            || self.expired()
        {
            return None;
        }
        self.ms = ms;
        self.send(op, stage).then_some(())
    }
    pub(super) fn batch(&mut self, view: usize, rows: &str) -> bool {
        self.owns(view)
            && !rows.is_empty()
            && rows.len() <= 640
            && rows
                .split('/')
                .enumerate()
                .all(|(n, r)| n < 32 && self.row(r).is_some())
    }
    pub(super) fn end(mut self, clean: bool) {
        if !self.available() {
            self.send(0, if clean { "live.end" } else { "live.incomplete" });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::FromRawFd;
    fn pair() -> (File, File) {
        extern "C" {
            fn pipe(pair: *mut i32) -> i32;
        }
        let mut pair = [-1; 2];
        // SAFETY: Successful pipe returns two newly owned descriptors.
        assert_eq!(unsafe { pipe(pair.as_mut_ptr()) }, 0);
        unsafe { (File::from_raw_fd(pair[0]), File::from_raw_fd(pair[1])) }
    }
    #[test]
    fn only_anonymous_output_and_an_approved_view_can_emit() {
        assert!(Feed::pipe(File::open("/dev/null").unwrap()).is_none());
        let (mut reader, writer) = pair();
        assert!(Feed::pipe(reader.try_clone().unwrap()).is_none());
        let mut f = Feed::pipe(writer).unwrap();
        assert!(!f.batch(1, "0,1,0"));
        assert!(!f.begin(0));
        assert!(f.begin(1));
        assert!(!f.begin(2));
        assert!(!f.batch(2, "0,1,0"));
        assert!(f.batch(1, "1,1,0/7,2,1"));
        for bad in [
            "8,1,DoNotDisclose",
            "8,1,0,1",
            "7,1,1\n",
            "6,1,1",
            "8,0,1",
            "8,1,99",
            "8,4097,0",
            "300000,1,0",
            "",
        ] {
            assert!(!f.batch(1, bad));
        }
        f.end(true);
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text.lines().count(), 4);
        for (line, name) in
            text.lines()
                .zip(["live.begin", "play.requested", "play.active", "live.end"])
        {
            assert!(line.contains(name));
        }
        assert!(!text.contains("DoNotDisclose"));
    }
    #[test]
    fn scope_limits_and_stalled_or_gone_reader_stop_the_stream() {
        let (reader, writer) = pair();
        let mut f = Feed::pipe(writer).unwrap();
        assert!(f.begin(1));
        f.wall -= LIMIT;
        assert!(!f.batch(1, "0,1,0"));
        f.wall = SystemTime::now();
        f.started -= LIMIT;
        assert!(!f.batch(1, "0,1,0"));
        f.started = Instant::now();
        f.seq = MAX_ROWS + 1;
        assert!(!f.batch(1, "0,1,0"));
        f.seq = 1;
        extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        assert_eq!(unsafe { fcntl(f.output.as_raw_fd(), 3) } & 4, 4);
        let bytes = [0; 512];
        let mut full = false;
        for _ in 0..4096 {
            if let Err(e) = f.output.write(&bytes) {
                assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
                full = true;
                break;
            }
        }
        assert!(full);
        while f.batch(1, "1,1,0") {}
        assert!(f.seq < MAX_ROWS);
        drop(reader);
        assert!(!f.batch(1, "2,1,0"));
    }
    #[test]
    fn native_dictionary_matches_the_embedded_recorder() {
        let js = include_str!("../../web/diagnostics.js");
        let stages: Vec<_> = js
            .split_once("const labels={")
            .unwrap()
            .1
            .split_once("};")
            .unwrap()
            .0
            .lines()
            .filter_map(|l| l.trim().strip_prefix('\'')?.split_once("':").map(|v| v.0))
            .collect();
        assert_eq!(STAGES, stages);
    }
}
