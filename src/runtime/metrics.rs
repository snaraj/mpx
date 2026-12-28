//! Optional resident aggregates. The wire protocol and ordinary stderr mode
//! have no dependency on the observer or on any downstream consumer.
use super::{activity::Sample, Activity};
use crate::{
    catalog::{Index, ReadStep},
    json::{object, Value},
    transport::{self, Frame},
    Engine,
};
use std::{
    fs::File,
    io::{self, Write},
    os::fd::AsFd,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{sync_channel, SyncSender, TrySendError},
        Arc, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const LIMIT: usize = 4096;
const EXPIRY: Duration = Duration::from_secs(150);
const BOUNDS_MS: [u64; 10] = [1, 5, 10, 25, 50, 100, 250, 500, 1000, 5000];

fn increment(value: &mut u64) {
    *value = value.saturating_add(1);
}

fn bump(value: &AtomicU64) -> u64 {
    value
        .fetch_update(Relaxed, Relaxed, |n| Some(n.saturating_add(1)))
        .unwrap_or(u64::MAX)
        .saturating_add(1)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Default)]
struct Histogram {
    // One increment per observation. The adapter computes cumulative counts.
    counts: [u64; 11],
    ns: u64,
}

impl Histogram {
    fn add(&mut self, elapsed: Duration) {
        let bin = BOUNDS_MS.partition_point(|&ms| elapsed > Duration::from_millis(ms));
        increment(&mut self.counts[bin]);
        self.ns = self
            .ns
            .saturating_add(elapsed.as_nanos().min(u64::MAX as u128) as u64);
    }

    fn json(&self) -> Value {
        object([("bins", numbers(&self.counts)), ("sum_ns", self.ns.into())])
    }
}

fn numbers(values: &[u64]) -> Value {
    Value::Array(values.iter().copied().map(Value::from).collect())
}

#[derive(Clone)]
struct Media {
    catalog: Weak<Index>,
    when: Instant,
    seq: u64,
    last_ok: u64,
    last_failure: u64,
    result: &'static str,
    flush: &'static str,
}

impl Media {
    fn json(&self, now: Instant) -> Value {
        let left = EXPIRY
            .saturating_sub(now.saturating_duration_since(self.when))
            .as_millis();
        if left == 0 {
            return Value::Null;
        }
        object([
            ("seq", self.seq.into()),
            ("remaining_ms", (left as u64).into()),
            ("last_ok", self.last_ok.into()),
            ("last_failure", self.last_failure.into()),
            ("result", self.result.into()),
            ("flush", self.flush.into()),
        ])
    }
}

#[derive(Clone, Default)]
struct Counts {
    requests: [u64; 20],
    bytes: u64,
    catalog: Histogram,
    read: Histogram,
    flush: Histogram,
    media: Option<Media>,
}

#[derive(Default)]
struct Loss {
    full: AtomicU64,
    contention: AtomicU64,
    writer: AtomicU64,
    summary_pending: AtomicBool,
}

struct Sink {
    sender: SyncSender<(String, bool)>,
    lost: Arc<Loss>,
}

impl Sink {
    fn start(mut out: impl Write + Send + 'static) -> io::Result<Self> {
        let (sender, reader) = sync_channel::<(String, bool)>(8);
        let lost = Arc::new(Loss::default());
        let report = Arc::clone(&lost);
        // One detached writer owns the raw descriptor. A stalled pipe can
        // retain at most one in-flight line and eight queued lines. No join
        // on shutdown, no retry, and no stderr lock shared with producers.
        thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                for (line, summary) in reader {
                    if summary {
                        report.summary_pending.store(false, Relaxed);
                    }
                    if out.write(line.as_bytes()).ok() != Some(line.len()) {
                        bump(&report.writer);
                    }
                }
            })?;
        Ok(Self { sender, lost })
    }

    fn submit(&self, line: &str, summary: bool) {
        if line.len() > LIMIT || (summary && self.lost.summary_pending.swap(true, Relaxed)) {
            bump(&self.lost.full);
            return;
        }
        match self.sender.try_send((line.to_owned(), summary)) {
            Err(TrySendError::Full(_)) => {
                bump(&self.lost.full);
            }
            Err(TrySendError::Disconnected(_)) => {
                bump(&self.lost.writer);
            }
            Ok(()) => return,
        }
        if summary {
            self.lost.summary_pending.store(false, Relaxed);
        }
    }

    fn losses(&self) -> [u64; 3] {
        let lost = &self.lost;
        [
            lost.full.load(Relaxed),
            lost.contention.load(Relaxed),
            lost.writer.load(Relaxed),
        ]
    }
}

pub(super) struct Monitor {
    sink: Sink,
    start: u64,
    read_id: AtomicU64,
    counts: Mutex<Counts>,
}

#[derive(Default)]
pub(super) struct Publication {
    seq: u64,
    previous: Option<([u64; 20], u64, [u64; 3], u64)>,
}

impl Monitor {
    pub(super) fn configure(
        mode: Option<&std::ffi::OsStr>,
        activity: &mut Activity,
    ) -> Option<Arc<Self>> {
        if mode != Some(std::ffi::OsStr::new("summary")) {
            return None;
        }
        // Clone the existing descriptor without opening a path, altering its
        // flags or taking Rust's buffered stderr lock on the writing thread.
        let file = File::from(io::stderr().as_fd().try_clone_to_owned().ok()?);
        let monitor = Self::attach(activity, file).ok()?;
        Some(monitor)
    }

    fn attach(activity: &mut Activity, out: impl Write + Send + 'static) -> io::Result<Arc<Self>> {
        let monitor = Arc::new(Self {
            sink: Sink::start(out)?,
            start: now_ms(),
            counts: Mutex::default(),
            read_id: AtomicU64::new(0),
        });
        let logs = Arc::clone(&monitor);
        activity.write = Box::new(move |line| logs.sink.submit(line, false));
        Ok(monitor)
    }

    fn update(&self, f: impl FnOnce(&mut Counts)) {
        if let Ok(mut counts) = self.counts.try_lock() {
            f(&mut counts);
        } else {
            bump(&self.sink.lost.contention);
        }
    }

    fn record_read(&self, index: &Arc<Index>, result: &'static str, elapsed: Duration) -> u64 {
        // Order at the media boundary, before encoding or a possibly slow
        // flush. A lost observation invalidates the preceding state.
        let seq = bump(&self.read_id);
        self.update(|c| {
            c.read.add(elapsed);
            if seq != self.read_id.load(Relaxed) || seq == u64::MAX {
                return;
            }
            let catalog = Arc::downgrade(index);
            let prior = c
                .media
                .as_ref()
                .filter(|m| m.catalog.ptr_eq(&catalog) && m.seq + 1 == seq);
            let success = result == "ok";
            c.media = Some(Media {
                catalog,
                when: Instant::now(),
                seq,
                last_ok: if success {
                    seq
                } else {
                    prior.map_or(0, |m| m.last_ok)
                },
                last_failure: if success {
                    prior.map_or(0, |m| m.last_failure)
                } else {
                    seq
                },
                result,
                flush: if success { "pending" } else { "skipped" },
            });
        });
        seq
    }

    fn terminal(
        &self,
        sample: &Sample,
        read: u64,
        elapsed: Duration,
        flushed: bool,
        cancelled: bool,
    ) {
        let op = match sample.operation {
            "read" => 0,
            "detail" => 1,
            "search" | "artist" | "lyrics" | "cover" | "previews" => 2,
            "control" => 3,
            _ => 4,
        };
        let outcome = match (flushed, sample.error) {
            (false, _) if cancelled => 3,
            (false, _) | (_, Some("unavailable" | "internal")) => 2,
            (true, Some(_)) if read != 0 => 2,
            (true, Some(_)) => 1,
            (true, None) => 0,
        };
        self.update(|c| {
            increment(&mut c.requests[4 * op + outcome]);
            c.flush.add(elapsed);
            if flushed {
                c.bytes = c.bytes.saturating_add(sample.read_bytes as u64);
            }
            if let Some(m) = c
                .media
                .as_mut()
                .filter(|m| m.seq == read && m.result == "ok")
            {
                m.flush = if !flushed || sample.error.is_some() {
                    "failed"
                } else {
                    "ok"
                };
            }
        });
    }

    pub(super) fn frame(
        &self,
        engine: &Engine,
        line: &[u8],
        invalid: Option<Frame>,
        out: &mut impl Write,
        stop: impl FnOnce() -> bool,
    ) -> io::Result<Option<Sample>> {
        let mut read = 0;
        let response = invalid.unwrap_or_else(|| {
            transport::observed_reply(engine, line, |req| {
                let mut start = Instant::now();
                engine.observed_audio(req, |step, index| match step {
                    ReadStep::Catalog => self.update(|c| c.catalog.add(start.elapsed())),
                    ReadStep::Reading => start = Instant::now(),
                    ReadStep::Read => read = self.record_read(index, "ok", start.elapsed()),
                    ReadStep::Changed => read = self.record_read(index, "changed", start.elapsed()),
                    ReadStep::Unavailable => {
                        read = self.record_read(index, "unavailable", start.elapsed())
                    }
                })
            })
        });
        let start = Instant::now();
        let wrote = response.write(out);
        let elapsed = start.elapsed();
        let sample = Sample::frame(line, &response);
        if let Some(s) = &sample {
            self.terminal(s, read, elapsed, wrote.is_ok(), wrote.is_err() && stop());
        }
        wrote.map(|_| sample)
    }

    pub(super) fn publish(
        &self,
        state: &mut Publication,
        engine: &Engine,
        active: u64,
        checked: bool,
    ) {
        // Copy fixed counters under the lock. No serialization or output inside it.
        let Ok(counts) = self.counts.try_lock().map(|c| c.clone()) else {
            bump(&self.sink.lost.contention);
            return;
        };
        let read = self.read_id.load(Relaxed);
        let media = counts
            .media
            .as_ref()
            .filter(|m| {
                (checked || m.result != "ok")
                    && m.seq == read
                    && engine.current_index().is_some_and(|i| i.ptr_eq(&m.catalog))
            })
            .map_or(Value::Null, |m| m.json(Instant::now()));
        let loss = self.sink.losses();
        let signature = (
            counts.requests,
            active,
            loss,
            if media == Value::Null { 0 } else { read },
        );
        if state.previous == Some(signature) {
            return;
        }
        state.previous = Some(signature);
        increment(&mut state.seq);
        let mut line = object([
            ("event", "mpx.metrics".into()),
            ("v", 1u64.into()),
            ("start_ms", self.start.into()),
            ("ts_ms", now_ms().into()),
            ("seq", state.seq.into()),
            ("active", active.into()),
            ("requests", numbers(&counts.requests)),
            ("audio_bytes", counts.bytes.into()),
            ("dropped", numbers(&loss)),
            ("catalog", counts.catalog.json()),
            ("read", counts.read.json()),
            ("flush", counts.flush.json()),
            ("media", media),
        ])
        .stringify();
        line.push('\n');
        self.sink.submit(&line, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog_tests::flac,
        codec::sha256,
        json,
        runtime::{rescan, tests::Volume, PROBE},
    };
    use std::{
        fs,
        sync::mpsc::{channel, Receiver, Sender},
    };

    struct Capture(Sender<Vec<u8>>);
    impl Write for Capture {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.send(data.to_owned()).unwrap();
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn fixture() -> (Volume, Engine, String, String) {
        let dir = Volume::new();
        let media = dir.0.join("media");
        fs::create_dir(&media).unwrap();
        let bytes = flac(&["TITLE=private-marker"], false);
        fs::write(media.join("private-name.flac"), &bytes).unwrap();
        let engine = rescan(&dir.0, false).unwrap();
        let page = engine.request(&object([("op", "search".into())])).unwrap();
        let id = page.get("items").unwrap().as_array().unwrap()[0]
            .get("id")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        (dir, engine, id, sha256(&bytes))
    }

    fn read(op: &str, id: &str, hash: &str) -> Vec<u8> {
        object([
            ("op", op.into()),
            ("track", id.into()),
            ("sha256", hash.into()),
            ("offset", 0usize.into()),
            ("count", 7usize.into()),
        ])
        .stringify()
        .into_bytes()
    }

    fn capture() -> (Activity, Arc<Monitor>, Receiver<Vec<u8>>) {
        let mut activity = Activity::new();
        let (send, recv) = channel();
        let metrics = Monitor::attach(&mut activity, Capture(send)).unwrap();
        (activity, metrics, recv)
    }

    fn next(lines: &Receiver<Vec<u8>>) -> Value {
        let line = lines.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(line.len() <= LIMIT && line.ends_with(b"\n"));
        let text = std::str::from_utf8(&line).unwrap();
        assert!(!text.contains("private-"));
        json::parse(text).unwrap()
    }

    #[test]
    fn evidence_survives_poll_and_wrong_digest_then_follows_actual_read() {
        let (dir, engine, id, digest) = fixture();
        let (activity, metrics, lines) = capture();
        let mut state = Publication::default();
        let request = read("read_binary", &id, &digest);
        let probe = PROBE.as_bytes();
        let observed = |line: &[u8]| {
            let mut bytes = Vec::new();
            let sample = metrics
                .frame(&engine, line, None, &mut bytes, || false)
                .unwrap();
            let mut baseline = Vec::new();
            transport::reply(&engine, line)
                .write(&mut baseline)
                .unwrap();
            assert_eq!(bytes, baseline);
            sample
        };
        let mut snapshot = |healthy| {
            metrics.publish(&mut state, &engine, activity.active(), healthy);
            let report = next(&lines);
            assert!(!report.stringify().contains(&digest));
            assert!(!report.stringify().contains(&id));
            report
        };
        assert!(observed(probe).is_none());
        assert_eq!(snapshot(true).get("media"), Some(&Value::Null));
        for op in ["read", "read_binary"] {
            assert_eq!(observed(&read(op, &id, &digest)).unwrap().read_bytes, 7);
        }
        let good = snapshot(true);
        assert_eq!(good.get("audio_bytes"), Some(&14usize.into()));
        let status = good.get("media").unwrap();
        assert_eq!(status.get("seq"), Some(&2usize.into()));
        assert_eq!(status.get("flush"), Some(&"ok".into()));
        let root = dir.0.join("media");
        let held = dir.0.join("held");
        fs::rename(&root, &held).unwrap();
        assert_eq!(observed(&request).unwrap().error, Some("unavailable"));
        assert!(observed(probe).is_none());
        assert_eq!(
            observed(&read("read", &id, &"0".repeat(64))).unwrap().error,
            Some("changed")
        );
        let down = snapshot(false);
        let status = down.get("media").unwrap();
        assert_eq!(status.get("seq"), Some(&3usize.into()));
        assert_eq!(status.get("last_ok"), Some(&2usize.into()));
        assert_eq!(status.get("result"), Some(&"unavailable".into()));
        assert_eq!(status.get("flush"), Some(&"skipped".into()));
        fs::create_dir(&root).unwrap();
        assert_eq!(observed(&request).unwrap().error, Some("changed"));
        assert_eq!(
            snapshot(true).get("media").unwrap().get("result"),
            Some(&"changed".into())
        );
        fs::remove_dir(&root).unwrap();
        fs::rename(&held, &root).unwrap();
        let sample = observed(&request).unwrap();
        // Simulate an obsolete completion from the first successful read.
        metrics.terminal(&sample, 1, Duration::ZERO, false, false);
        let restored = snapshot(true);
        // A complete synthetic record for independent adapter verification.
        println!("{}", restored.stringify());
        let status = restored.get("media").unwrap();
        assert_eq!(status.get("last_failure"), Some(&4usize.into()));
        assert_eq!(status.get("last_ok"), Some(&5usize.into()));
        assert_eq!(status.get("flush"), Some(&"ok".into()));
        assert_eq!(restored.get("audio_bytes"), Some(&21usize.into()));
        let requests = restored.get("requests").unwrap().as_array().unwrap();
        assert_eq!(
            &requests[..4],
            &[Value::from(3u64), 1u64.into(), 3u64.into(), 0u64.into()]
        );
        let mut closed = &mut [][..];
        assert!(metrics
            .frame(&engine, &request, None, &mut closed, || false)
            .is_err());
        let broken = snapshot(true);
        assert_eq!(broken.get("audio_bytes"), Some(&21usize.into()));
        assert_eq!(
            broken.get("media").unwrap().get("flush"),
            Some(&"failed".into())
        );
        let latest = metrics.counts.lock().unwrap().media.clone().unwrap();
        assert_eq!(latest.json(latest.when + EXPIRY), Value::Null);
        fs::write(root.join("added.flac"), flac(&["TITLE=added"], false)).unwrap();
        rescan(&dir.0, false).unwrap();
        assert!(observed(probe).is_none());
        assert_eq!(snapshot(true).get("media"), Some(&Value::Null));
    }

    #[test]
    fn defaults_idle_and_saturation_are_bounded() {
        let mut plain = Activity::new();
        assert!(Monitor::configure(None, &mut plain).is_none());
        assert!(Monitor::configure(Some("anything".as_ref()), &mut plain).is_none());
        assert!(Monitor::configure(Some("summary".as_ref()), &mut plain).is_some());
        let (_dir, engine, _, _) = fixture();
        let (_, metrics, lines) = capture();
        let mut state = Publication::default();
        metrics.update(|c| {
            c.requests.fill(u64::MAX);
            c.bytes = u64::MAX;
            for h in [&mut c.catalog, &mut c.read, &mut c.flush] {
                h.counts.fill(u64::MAX);
                h.ns = u64::MAX;
                h.add(Duration::MAX);
            }
        });
        metrics.publish(&mut state, &engine, 4, true);
        assert_eq!(next(&lines).get("audio_bytes"), Some(&u64::MAX.into()));
        metrics.publish(&mut state, &engine, 4, true);
        assert_eq!(state.seq, 1);
        let guard = metrics.counts.lock().unwrap();
        metrics.update(|_| panic!("must skip contention"));
        drop(guard);
        assert_eq!(metrics.sink.losses(), [0, 1, 0]);
        metrics.sink.submit(&"x".repeat(LIMIT + 1), false);
        assert_eq!(metrics.sink.losses(), [1, 1, 0]);
    }

    #[test]
    fn inclusive_bucket_edges_and_overflow() {
        let mut h = Histogram::default();
        for ms in BOUNDS_MS {
            h.add(Duration::from_millis(ms));
            h.add(Duration::from_millis(ms) + Duration::from_nanos(1));
        }
        assert_eq!(h.counts, [1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1]);
    }

    #[test]
    fn unavailable_writer_cannot_stop_existing_log_or_response() {
        struct Paused(Receiver<()>);
        impl Write for Paused {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                let _ = self.0.recv_timeout(Duration::from_secs(5));
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                unreachable!()
            }
        }
        let (hold, blocked) = channel();
        let mut activity = Activity::new();
        let metrics = Monitor::attach(&mut activity, Paused(blocked)).unwrap();
        let (_dir, engine, id, digest) = fixture();
        let start = Instant::now();
        for _ in 0..10000 {
            activity.index_start();
        }
        let mut out = vec![];
        metrics
            .frame(
                &engine,
                &read("read_binary", &id, &digest),
                None,
                &mut out,
                || false,
            )
            .unwrap();
        assert!(out.starts_with(b"\0MPX"));
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(metrics.sink.losses()[0] >= 9991);
        drop(hold);
    }
}
