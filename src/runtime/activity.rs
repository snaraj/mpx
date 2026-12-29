//! Keep the raw protocol outside the log writer, even when it is malformed.
use super::{wait, PollFd, OUT};
use crate::json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::{Duration, Instant, SystemTime};

type Label = &'static str;
type Fields = Vec<(Label, Value)>;

pub(crate) fn stderr(line: &str) {
    // One short write per record. Do not queue logs or wait for a full pipe.
    let mut fd = [PollFd::new(2, OUT)];
    if wait(&mut fd, 0).is_ok() && fd[0].revents & OUT != 0 {
        let _ = io::stderr().lock().write(line.as_bytes());
    }
}

pub(super) struct Activity {
    #[cfg(any(target_os = "linux", test))]
    started: Instant,
    totals: BTreeMap<Label, u64>,
    last: BTreeMap<(Label, Label), Instant>,
    pub(super) write: Box<dyn FnMut(&str) + Send>,
}

impl Activity {
    pub(super) fn new() -> Self {
        let names = [
            "connected",
            "closed",
            "active",
            "requests",
            "reads",
            "read_bytes",
            "response_bytes",
            "controls",
            "errors",
            "rejected",
            "suppressed",
        ];
        Self {
            #[cfg(any(target_os = "linux", test))]
            started: Instant::now(),
            totals: names.into_iter().map(|name| (name, 0)).collect(),
            last: BTreeMap::new(),
            write: Box::new(stderr),
        }
    }

    fn add(&mut self, name: Label, n: u64) -> u64 {
        let v = self.totals.entry(name).or_default();
        *v = v.saturating_add(n).min(i64::MAX as u64);
        *v
    }

    fn emit(&mut self, event: Label, mut fields: Fields) {
        let time = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        fields.push(("ts_ms", (time.as_millis() as u64).into()));
        fields.push(("event", event.into()));
        let mut line =
            Value::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()).stringify();
        line.push('\n');
        (self.write)(&line);
    }

    fn limited(&mut self, event: Label, label: Label, fields: Fields) {
        let now = Instant::now();
        let key = (event, label);
        if self
            .last
            .get(&key)
            .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(10))
        {
            self.add("suppressed", 1);
            return;
        }
        self.last.insert(key, now);
        self.emit(event, fields);
    }

    fn error(&mut self, stage: Label, error: Label, mut context: Fields) {
        if error == "capacity" {
            self.add("rejected", 1);
        }
        context.push(("stage", stage.into()));
        context.push(("error", error.into()));
        context.push(("errors", self.add("errors", 1).into()));
        self.limited("error", error, context);
    }

    pub(super) fn failure(&mut self, stage: Label, error: Label) {
        self.error(stage, error, vec![]);
    }

    pub(super) fn index_start(&mut self) {
        self.emit("index_start", vec![]);
    }

    pub(super) fn index_complete(&mut self, elapsed: Duration, count: usize) {
        self.emit(
            "index_complete",
            vec![
                ("elapsed_ms", (elapsed.as_millis() as u64).into()),
                ("catalog_count", count.into()),
            ],
        );
    }
}

#[cfg(any(target_os = "linux", test))]
mod daemon {
    use super::*;
    use crate::json;

    fn label(value: Option<&Value>, allowed: &[Label]) -> Label {
        let s = value.and_then(Value::as_str);
        allowed
            .iter()
            .copied()
            .find(|&v| Some(v) == s)
            .unwrap_or("unknown")
    }

    // The service writes compact JSON. Base64 contains no quotes or escapes.
    // Measure short reads and EOF from the delivered data without building a
    // second copy of a large response, decoding it or trusting requested count.
    fn read_size(response: &str) -> usize {
        let Some(data) = response
            .split_once("\"data\":\"")
            .and_then(|(_, s)| s.split_once('"'))
            .map(|(data, _)| data)
        else {
            return 0;
        };
        (data.len() / 4 * 3)
            .saturating_sub(data.ends_with('=') as usize + data.ends_with("==") as usize)
    }

    pub(in crate::runtime) struct Sample {
        pub(in crate::runtime) operation: Label,
        action: Label,
        pub(in crate::runtime) error: Option<Label>,
        pub(in crate::runtime) read_bytes: usize,
        response_bytes: usize,
    }

    impl Sample {
        pub(in crate::runtime) fn frame(
            line: &[u8],
            frame: &crate::transport::Frame,
        ) -> Option<Self> {
            let mut sample = Self::delivered(line, &frame.line)?;
            if !frame.bytes.is_empty() {
                sample.read_bytes = frame.bytes.len();
                sample.response_bytes += 8 + frame.bytes.len();
            }
            Some(sample)
        }

        pub(in crate::runtime) fn delivered(line: &[u8], response: &str) -> Option<Self> {
            let request = (line.len() <= crate::runtime::MAX_LINE)
                .then(|| {
                    std::str::from_utf8(line)
                        .ok()
                        .and_then(|s| json::parse(s).ok())
                })
                .flatten()
                .unwrap_or(Value::Null);
            let operation =
                if request.get("op").and_then(Value::as_str) == Some(crate::transport::READ) {
                    "read"
                } else {
                    label(
                        request.get("op"),
                        &[
                            "search", "detail", "lyrics", "artist", "cover", "previews", "read",
                            "state", "control", "playlists", "organize",
                        ],
                    )
                };
            let action = label(
                request.get("action"),
                &[
                    "select", "enqueue", "prepend", "sequence", "move", "remove", "next", "clear",
                    "take", "play", "pause",
                ],
            );
            // Error envelopes have only two fields and a short public code.
            let error = if response.len() <= 256 && response.contains("\"error\"") {
                json::parse(response)
                    .ok()
                    .filter(|r| r.get("ok").and_then(Value::as_bool) == Some(false))
                    .map(|r| {
                        match label(
                            r.get("error"),
                            &["invalid", "range", "missing", "changed", "unavailable"],
                        ) {
                            "unknown" => "internal",
                            known => known,
                        }
                    })
            } else {
                None
            };
            if error.is_none()
                && (operation == "state"
                    || (operation == "search"
                        && request.get("after").and_then(Value::as_u64) == Some(i64::MAX as u64)
                        && request.get("limit").and_then(Value::as_u64) == Some(1)
                        && matches!(&request, Value::Object(m) if m.len() == 3)))
            {
                return None;
            }
            Some(Self {
                operation,
                action,
                error,
                read_bytes: if operation == "read" && error.is_none() {
                    read_size(response)
                } else {
                    0
                },
                response_bytes: response.len() + 1,
            })
        }
    }

    impl Activity {
        pub(in crate::runtime) fn active(&self) -> u64 {
            self.totals["active"]
        }

        pub(in crate::runtime) fn startup(&mut self) {
            self.emit("startup", vec![("version", crate::version::VERSION.into())]);
        }

        pub(in crate::runtime) fn ready(&mut self, count: usize) {
            self.emit(
                "ready",
                vec![
                    (
                        "elapsed_ms",
                        (self.started.elapsed().as_millis() as u64).into(),
                    ),
                    ("catalog_count", count.into()),
                ],
            );
        }

        pub(in crate::runtime) fn request(&mut self, first: bool, s: Sample) {
            if first {
                let connected = self.add("connected", 1);
                let active = self.add("active", 1);
                self.limited(
                    "connected",
                    "",
                    vec![("active", active.into()), ("connected", connected.into())],
                );
            }
            self.add("requests", 1);
            self.add("response_bytes", s.response_bytes as u64);
            if let Some(error) = s.error {
                let mut fields = vec![("operation", s.operation.into())];
                if s.operation == "control" {
                    fields.push(("action", s.action.into()));
                }
                self.error("request", error, fields);
            } else if s.operation == "read" {
                self.add("reads", 1);
                self.add("read_bytes", s.read_bytes as u64);
            } else if s.operation == "control" {
                let controls = self.add("controls", 1);
                self.limited(
                    "control",
                    s.action,
                    vec![("action", s.action.into()), ("controls", controls.into())],
                );
            }
        }

        fn counters(&self) -> Fields {
            self.totals.iter().map(|(&k, &v)| (k, v.into())).collect()
        }

        pub(in crate::runtime) fn closed(&mut self) {
            self.add("closed", 1);
            if let Some(active) = self.totals.get_mut("active") {
                *active = active.saturating_sub(1);
            }
            self.limited("closed", "", self.counters());
        }

        fn report(&mut self, event: Label, mut fields: Fields) {
            fields.push((
                "elapsed_ms",
                (self.started.elapsed().as_millis() as u64).into(),
            ));
            fields.extend(self.counters());
            self.emit(event, fields);
        }

        pub(in crate::runtime) fn summary(&mut self, count: Option<usize>) {
            let mut fields = vec![("healthy", count.is_some().into())];
            if let Some(n) = count {
                fields.push(("catalog_count", n.into()));
            } else {
                self.failure("summary", "storage");
            }
            self.report("summary", fields);
        }

        pub(in crate::runtime) fn shutdown(&mut self, reason: Label) {
            self.report("shutdown", vec![("reason", reason.into())]);
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) use daemon::Sample;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{json, runtime::PROBE};
    use std::sync::{Arc, Mutex};

    #[test]
    fn base64_counts_eof_and_every_padding_length() {
        for n in [0, 1, 2, 3, 4, 5, 65_536] {
            let data = crate::codec::base64(&vec![0xff; n]);
            let response = json::object([
                ("ok", true.into()),
                ("result", json::object([("data", data.into())])),
            ]);
            let sample = Sample::frame(
                br#"{"op":"read","count":99999}"#,
                &response.stringify().into(),
            )
            .unwrap();
            let mut activity = Activity::new();
            activity.write = Box::new(|_| {});
            activity.request(true, sample);
            assert_eq!(activity.totals["reads"], 1);
            assert_eq!(activity.totals["read_bytes"], n as u64);
        }
    }

    #[test]
    fn polls_suppression_counts_and_redaction() {
        let lines = Arc::new(Mutex::new(String::new()));
        let capture = Arc::clone(&lines);
        let mut a = Activity::new();
        a.write = Box::new(move |line| capture.lock().unwrap().push_str(line));
        a.startup();
        a.ready(3);
        let ok = r#"{"ok":true,"result":{}}"#;
        for poll in [
            PROBE.as_bytes(),
            br#"{"op":"state","client":"private-client"}"#,
        ] {
            assert!(Sample::delivered(poll, ok).is_none());
        }
        let read = r#"{"ok":true,"result":{"data":"YQ==","size":1024}}"#;
        let bad = r#"{"error":"invalid","ok":false}"#;
        let mut bytes = 0;
        let mut send = |request: &[u8], response: &str| {
            let sample = Sample::delivered(request, response).unwrap();
            a.request(bytes == 0, sample);
            bytes += response.len() + 1;
        };
        send(br#"{"op":"read","track":"private-id","count":99}"#, read);
        for _ in 0..2 {
            send(
                br#"{"op":"control","action":"enqueue","client":"private-client"}"#,
                ok,
            );
        }
        for _ in 0..25 {
            send(br#"{"op":"private-op","action":"private-action"}"#, bad);
        }
        send(
            br#"{"op":"control","action":"private-action"}"#,
            r#"{"ok":false,"error":"private-code"}"#,
        );
        send(br#"{"op":"state"}"#, r#"{"ok":false,"error":"changed"}"#);
        a.summary(Some(3));
        a.closed();
        a.shutdown("stopped");
        let output = lines.lock().unwrap();
        assert!(!output.contains("private"));
        assert!(!output.contains("YQ=="));
        let records: Vec<_> = output.lines().map(|s| json::parse(s).unwrap()).collect();
        let events: Vec<_> = records
            .iter()
            .map(|r| r.get("event").unwrap().as_str().unwrap())
            .collect();
        assert_eq!(
            events,
            [
                "startup",
                "ready",
                "connected",
                "control",
                "error",
                "error",
                "error",
                "summary",
                "closed",
                "shutdown"
            ]
        );
        assert_eq!(records[5].get("action").unwrap().as_str(), Some("unknown"));
        assert_eq!(records[7].get("active").unwrap().as_u64(), Some(1));
        let final_record = records.last().unwrap();
        for (name, n) in [
            ("connected", 1),
            ("closed", 1),
            ("active", 0),
            ("requests", 30),
            ("reads", 1),
            ("read_bytes", 1),
            ("response_bytes", bytes as u64),
            ("controls", 2),
            ("errors", 27),
            ("rejected", 0),
            ("suppressed", 25),
        ] {
            assert_eq!(
                final_record.get(name).and_then(Value::as_u64),
                Some(n),
                "{name}"
            );
        }
    }

    #[test]
    fn bounded_log_keys_and_unhealthy_summary() {
        let lines = Arc::new(Mutex::new(String::new()));
        let capture = Arc::clone(&lines);
        let mut a = Activity::new();
        a.write = Box::new(move |line| capture.lock().unwrap().push_str(line));
        for _ in 0..100 {
            a.failure("listener", "capacity");
        }
        assert_eq!(a.last.len(), 1);
        a.last.insert(
            ("error", "capacity"),
            Instant::now() - Duration::from_secs(11),
        );
        a.failure("listener", "capacity");
        a.summary(None);
        let output = lines.lock().unwrap();
        assert_eq!(output.lines().count(), 4);
        let r = json::parse(output.lines().last().unwrap()).unwrap();
        assert_eq!(r.get("healthy"), Some(&Value::Bool(false)));
        assert!(r.get("catalog_count").is_none());
        assert_eq!(r.get("errors").unwrap().as_u64(), Some(102));
        assert_eq!(r.get("rejected").unwrap().as_u64(), Some(101));
        assert_eq!(r.get("suppressed").unwrap().as_u64(), Some(99));
    }
}
