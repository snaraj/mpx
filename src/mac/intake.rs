//! Only the native picker/drop path can stage bytes. Each source owns one
//! serial worker. No path, transport command or destination comes from JS.
use super::{bridge::Source, publish, tags};
use crate::{
    codec,
    json::{object, Value},
    probe,
    storage::IO,
    Result,
};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Seek, Write},
    os::unix::fs::OpenOptionsExt,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const BAD: &str = "invalid";
const LIMIT: u64 = 1 << 30;
const FIELDS: [&str; 9] = [
    "title",
    "artist",
    "album",
    "albumartist",
    "genre",
    "date",
    "tracknumber",
    "discnumber",
    "composer",
];
pub(super) const EXTENSIONS: [&str; 15] = [
    "flac", "mp3", "m4a", "alac", "aac", "wav", "wave", "aif", "aiff", "ogg", "oga", "opus", "ape",
    "wv", "wma",
];
fn supported(suffix: &str) -> bool {
    suffix
        .strip_prefix('.')
        .is_some_and(|s| EXTENSIONS.contains(&s))
}

struct Draft {
    source: Source,
    ticket: String,
    suffix: String,
    size: u64,
    offset: u64,
    seen: bool,
    file: File,
    last: Instant,
}

// Only the view and its pending jobs own the slot. Detachment drops
// the view's reference even when a begin request is already in flight.
#[derive(Default)]
pub(super) struct Slot(Mutex<Option<Draft>>);

fn nonce() -> String {
    extern "C" {
        fn arc4random_buf(buf: *mut u8, length: usize);
    }
    let mut bytes = [0u8; 16];
    // SAFETY: the OS fills this live, exclusively borrowed array.
    unsafe {
        arc4random_buf(bytes.as_mut_ptr(), bytes.len());
    }
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

fn scratch() -> Result<File> {
    let path = std::env::temp_dir().join(format!("mpx-{}", nonce()));
    let f = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| IO)?;
    fs::remove_file(path).map_err(|_| IO)?;
    Ok(f)
}

fn key(name: &str) -> &str {
    match name {
        "track" => "tracknumber",
        "disc" => "discnumber",
        "album_artist" | "album artist" => "albumartist",
        "year" => "date",
        other => other,
    }
}
fn fields(meta: &probe::Metadata) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (name, values) in &meta.tags {
        let name = key(name);
        if FIELDS.contains(&name) {
            if let Some(text) = values.first().filter(|v| v.len() <= 2048) {
                out.entry(name.to_owned())
                    .or_insert_with(|| text.clone().into());
            }
        }
    }
    out
}
fn editable(suffix: &str) -> bool {
    matches!(suffix, ".flac" | ".mp3")
}

fn draft(source: Source, suffix: &str, size: u64) -> Result<Draft> {
    if !supported(suffix) || !(4..=LIMIT).contains(&size) {
        return Err(BAD);
    }
    Ok(Draft {
        source,
        ticket: nonce(),
        suffix: suffix.to_owned(),
        size,
        offset: 0,
        file: scratch()?,
        seen: false,
        last: Instant::now(),
    })
}

fn confirmed(req: &Value) -> Result<BTreeMap<String, String>> {
    if req.get("confirmed").and_then(Value::as_bool) != Some(true) {
        return Err(BAD);
    }
    let Some(Value::Object(changes)) = req.get("changes") else {
        return Err(BAD);
    };
    let mut result = BTreeMap::new();
    for (k, v) in changes {
        let text = v.as_str().ok_or(BAD)?;
        if !FIELDS.contains(&k.as_str())
            || text.trim().is_empty()
            || text.len() > 2048
            || text.chars().any(char::is_control)
        {
            return Err(BAD);
        }
        result.insert(k.clone(), text.into());
    }
    Ok(result)
}

fn hosted(file: &mut File, suffix: &str) -> Result<()> {
    let program = option_env!("MPX_NATIVE_IMPORT").ok_or(IO)?;
    if !std::path::Path::new(program).is_absolute() || !supported(suffix) {
        return Err(IO);
    }
    file.rewind().map_err(|_| IO)?;
    let mut child = Command::new(program)
        .arg(suffix)
        .env_clear()
        // Preserve the desktop identity across a delayed launcher exec.
        .env("MPX_IMPORT_PARENT", std::process::id().to_string())
        .env("HOME", std::env::var_os("HOME").ok_or(IO)?)
        .env(
            "PATH",
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )
        .stdin(Stdio::from(file.try_clone().map_err(|_| IO)?))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| IO)?;
    let deadline = Instant::now() + Duration::from_secs(2400);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success().then_some(()).ok_or(IO),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(120)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(IO);
            }
        }
    }
}

fn publish_copy(source: Source, file: &mut File, suffix: &str) -> Result<()> {
    match source {
        Source::Hosted => hosted(file, suffix),
        Source::Folder => {
            let root = crate::desktop::local_media()?;
            publish::local(&root, file, suffix)?;
            crate::desktop_rescan()
        }
    }
}

fn step(
    slot: &mut Option<Draft>,
    source: Source,
    req: &Value,
    publish: impl FnOnce(Source, &mut File, &str) -> Result<()>,
) -> Result<Value> {
    let text = |name: &str| req.get(name).and_then(Value::as_str).ok_or(BAD);
    let number = |name: &str| req.get(name).and_then(Value::as_u64).ok_or(BAD);
    let action = text("action")?;
    if slot
        .as_ref()
        .is_some_and(|s| s.last.elapsed() > Duration::from_secs(900))
    {
        *slot = None
    }
    if action == "begin" {
        // One editor per view. A new file supersedes only this view's
        // abandoned draft, even if a previous cancel never reached us.
        let next = draft(source, text("suffix")?, number("size")?)?;
        let response = object([("ticket", next.ticket.clone().into())]);
        *slot = Some(next);
        return Ok(response);
    }
    let current = slot.as_mut().ok_or("missing")?;
    if current.ticket != text("ticket")? || current.source != source {
        return Err("missing");
    }
    current.last = Instant::now();
    match action {
        "cancel" => *slot = None,
        "chunk" => {
            let data = codec::unbase64(text("data")?)?;
            if current.seen
                || number("offset")? != current.offset
                || data.is_empty()
                || data.len() > 42 * 1024
                || data.len() as u64 > current.size - current.offset
            {
                return Err(BAD);
            }
            if current.file.write_all(&data).is_err() {
                *slot = None;
                return Err(IO);
            }
            current.offset += data.len() as u64;
        }
        "inspect" if current.offset == current.size => {
            let meta = probe::probe(&mut current.file, &current.suffix)?;
            current.seen = true;
            return Ok(object([
                ("fields", Value::Object(fields(&meta))),
                ("editable", editable(&current.suffix).into()),
            ]));
        }
        "commit" if current.seen && current.offset == current.size => {
            let changes = confirmed(req)?;
            if !changes.is_empty() && !editable(&current.suffix) {
                return Err(BAD);
            }
            current.file.rewind().map_err(|_| IO)?;
            if changes.is_empty() {
                publish(source, &mut current.file, &current.suffix)?;
            } else {
                let mut tagged = scratch()?;
                tags::rewrite(&mut current.file, &mut tagged, &current.suffix, &changes)?;
                tagged.flush().map_err(|_| IO)?;
                let original = probe::probe(&mut current.file, &current.suffix)?;
                let result = probe::probe(&mut tagged, &current.suffix)?;
                // Reject changes to unreviewed credits, including multi-value
                // ID3 text frames that the scalar editor cannot yet split.
                for field in changes.keys() {
                    let values = |meta: &probe::Metadata| {
                        meta.tags
                            .iter()
                            .filter(|(k, _)| key(k) == field)
                            .flat_map(|(_, vs)| vs.iter().cloned())
                            .skip(1)
                            .collect::<Vec<_>>()
                    };
                    if original.tags.iter().any(|(k, vs)| {
                        key(k) == field && vs.first().is_some_and(|v| v.len() > 2048)
                    }) || values(&original) != values(&result)
                    {
                        return Err(BAD);
                    }
                }
                let tags = fields(&result);
                if changes
                    .iter()
                    .any(|(k, v)| tags.get(k).and_then(Value::as_str) != Some(v.as_str()))
                {
                    return Err(BAD);
                }
                tagged.rewind().map_err(|_| IO)?;
                publish(source, &mut tagged, &current.suffix)?;
            }
            *slot = None;
        }
        _ => return Err(BAD),
    }
    Ok(object([]))
}

impl Slot {
    // A pending chunk can fill the source queue behind another window's
    // publication. Revoke its ticket without waiting on that queue or
    // blocking Cocoa on a worker that is already using this slot.
    pub(super) fn try_cancel(&self, source: Source, req: &Value) -> Option<Result<Value>> {
        if req.get("action").and_then(Value::as_str) != Some("cancel") {
            return None;
        }
        let mut slot = self.0.try_lock().ok()?;
        Some(step(&mut slot, source, req, |_, _, _| Err(BAD)))
    }
}

pub(super) fn handle(slot: &Arc<Slot>, source: Source, req: &Value) -> Result<Value> {
    // Dual-source operator builds must never write to the fallback share.
    if (source == Source::Folder && option_env!("MPX_NATIVE_TRANSPORT").is_some())
        || (source == Source::Hosted && option_env!("MPX_NATIVE_IMPORT").is_none())
    {
        return Err(IO);
    }
    let mut draft = slot.0.lock().map_err(|_| IO)?;
    step(&mut draft, source, req, publish_copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    #[test]
    fn cancelling_a_queued_chunk_bypasses_the_worker_and_cannot_cancel_its_successor() {
        let slot = Slot::default();
        let folder = Source::Folder;
        let begin = parse(r#"{"action":"begin","size":4,"suffix":".flac"}"#).unwrap();
        let run = |req: &Value| step(&mut slot.0.lock().unwrap(), folder, req, |_, _, _| Err(BAD));
        let res = run(&begin).unwrap();
        let old = res.get("ticket").unwrap().as_str().unwrap();
        let cancel = object([("action", "cancel".into()), ("ticket", old.into())]);
        let queued = object([
            ("action", "chunk".into()),
            ("ticket", old.into()),
            ("offset", 0u64.into()),
            ("data", "ZkxhQw==".into()),
        ]);
        let busy = slot.0.lock().unwrap();
        assert!(slot.try_cancel(folder, &cancel).is_none());
        drop(busy);
        slot.try_cancel(folder, &cancel).unwrap().unwrap();
        assert!(run(&queued).is_err());
        run(&begin).unwrap();
        let new = run(&begin).unwrap();
        assert!(slot.try_cancel(folder, &cancel).unwrap().is_err());
        assert_eq!(
            slot.0.lock().unwrap().as_ref().unwrap().ticket,
            new.get("ticket").unwrap().as_str().unwrap()
        );
    }

    #[test]
    fn uploads_are_ordered_scoped_and_require_review() {
        let mut slot = None;
        let folder = Source::Folder;
        let begin = |suffix: &str, size: u64| {
            object([
                ("action", "begin".into()),
                ("size", size.into()),
                ("suffix", suffix.into()),
            ])
        };
        let never =
            |_: Source, _: &mut File, _: &str| -> Result<()> { panic!("unexpected publication") };
        assert!(step(&mut slot, folder, &begin("../.mp3", 10), never).is_err());
        assert!(step(&mut slot, folder, &begin(".mp3", LIMIT + 1), never).is_err());
        let res = step(&mut slot, folder, &begin(".flac", 4), never).unwrap();
        let ticket = res.get("ticket").unwrap().as_str().unwrap();
        let req = |action: &str, offset: u64| {
            object([
                ("action", action.into()),
                ("ticket", ticket.into()),
                ("data", "ZkxhQw==".into()),
                ("offset", offset.into()),
            ])
        };
        assert!(step(&mut slot, folder, &req("inspect", 0), never).is_err());
        assert!(step(&mut slot, folder, &req("chunk", 1), never).is_err());
        assert!(step(&mut slot, Source::Hosted, &req("chunk", 0), never).is_err());
        step(&mut slot, folder, &req("chunk", 0), never).unwrap();
        for action in ["chunk", "inspect", "commit"] {
            assert!(step(&mut slot, folder, &req(action, 0), never).is_err());
        }
        step(&mut slot, folder, &req("cancel", 0), never).unwrap();
        assert!(slot.is_none());
        for bad in [
            r#"{"changes":{}}"#,
            r#"{"confirmed":false,"changes":{"title":"A"}}"#,
            r#"{"confirmed":true,"changes":{"path":"bad"}}"#,
            r#"{"confirmed":true,"changes":{"album":" "}}"#,
        ] {
            assert!(confirmed(&parse(bad).unwrap()).is_err())
        }
    }

    #[test]
    #[ignore = "compile with MPX_NATIVE_IMPORT pointing at the isolated test launcher"]
    fn hosted_copy_through_fixture_launcher() {
        // Never invoke an operator's configured import job from a test.
        let launcher = std::env::temp_dir().join("mpx-fixture-launcher");
        assert_eq!(
            option_env!("MPX_NATIVE_IMPORT"),
            Some(launcher.to_str().unwrap())
        );
        let mut file = scratch().unwrap();
        file.write_all(b"reviewed fixture").unwrap();
        hosted(&mut file, ".flac").unwrap();
    }

    #[test]
    #[ignore = "requires trusted read-only integration fixtures"]
    fn reviewed_copy_round_trip() {
        use std::io::Cursor;
        let fixture = std::path::PathBuf::from(std::env::var_os("MPX_INTAKE_FIXTURE").unwrap());
        let audio = fs::read(&fixture).unwrap();
        let mut pcm = Vec::new();
        crate::flac::decode(Cursor::new(&audio), &mut pcm).unwrap();
        let base = std::env::temp_dir().canonicalize().unwrap().join(nonce());
        fs::create_dir(&base).unwrap();
        let media = base.join("music");
        fs::create_dir(&media).unwrap();
        let state = base.join("index");
        crate::storage::state_dir(&state).unwrap();
        let mut draft = None;
        let source = Source::Folder;
        let forbidden =
            |_: Source, _: &mut File, _: &str| -> Result<()> { panic!("premature publication") };
        let begin = object([
            ("action", "begin".into()),
            ("size", audio.len().into()),
            ("suffix", ".flac".into()),
        ]);
        let id = step(&mut draft, source, &begin, forbidden).unwrap();
        let ticket = id.get("ticket").unwrap().clone();
        for (i, chunk) in audio.chunks(42 * 1024).enumerate() {
            let frame = object([
                ("action", "chunk".into()),
                ("ticket", ticket.clone()),
                ("offset", (i * 42usize * 1024).into()),
                ("data", codec::base64(chunk).into()),
            ]);
            let wire = format!("/intake\n{}", frame.stringify());
            let super::super::bridge::Command::Intake(body) =
                super::super::bridge::Command::parse(source, &wire).unwrap()
            else {
                panic!()
            };
            step(&mut draft, source, &body, forbidden).unwrap();
        }
        let tags = step(
            &mut draft,
            source,
            &object([("action", "inspect".into()), ("ticket", ticket.clone())]),
            forbidden,
        )
        .unwrap();
        assert_eq!(tags.get("editable").and_then(Value::as_bool), Some(true));
        let commit = |ok: bool| {
            object([
                ("action", "commit".into()),
                ("ticket", ticket.clone()),
                ("confirmed", ok.into()),
                (
                    "changes",
                    object([
                        ("title", "Import test".into()),
                        ("artist", "Name".into()),
                        ("album", "Review".into()),
                        ("genre", "Test".into()),
                        ("tracknumber", "7".into()),
                    ]),
                ),
            ])
        };
        assert!(step(&mut draft, source, &commit(false), forbidden).is_err());
        assert_eq!(fs::read_dir(&media).unwrap().count(), 0);
        step(&mut draft, source, &commit(true), |_, input, suffix| {
            publish::local(&media, input, suffix)
        })
        .unwrap();
        assert!(step(&mut draft, source, &commit(true), forbidden).is_err());
        assert_eq!(crate::scan(&state, &media, true).unwrap(), 1);
        let engine = crate::Engine::open(&state).unwrap();
        let result = engine
            .request(&parse(r#"{"op":"search","query":"Import test"}"#).unwrap())
            .unwrap();
        let track = &result.get("items").unwrap().as_array().unwrap()[0];
        assert_eq!(
            track.get("title").and_then(Value::as_str),
            Some("Import test")
        );
        let mut saved = fs::read_dir(media.join("MPX Imports")).unwrap();
        let path = saved.next().unwrap().unwrap().path();
        assert!(saved.next().is_none());
        let mut test = Vec::new();
        crate::flac::decode(File::open(path).unwrap(), &mut test).unwrap();
        assert_eq!(test.len(), pcm.len());
        assert!(test == pcm);
        assert!(fs::read(&fixture).unwrap() == audio);
        fs::remove_dir_all(base).unwrap();
    }
}
