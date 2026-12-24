//! Faceted metadata over an immutable catalog. Row numbers are local to this
//! snapshot. Only stable copy IDs cross the overlay's persistence boundary.
use crate::codec::sha256;
use crate::json::{self, object, Value};
use crate::storage::{self, CHANGED, IO};
use crate::Result;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

const BAD: &str = "invalid";
const OVERLAY: &str = "organize.mpx";
const MAGIC: &str = "MPXORG01";
const MAX_FILE: usize = 64 << 20;
const MAX_CELLS: usize = 1_000_000;
const MAX_EDITS: usize = 128;
const MAX_VALUES: usize = 64;
const MAX_VALUE_BYTES: usize = 1024;
const MAX_COLUMNS: usize = 2048;
const MAX_POSTINGS: usize = 32_000_000;
const MAX_DICTIONARY: usize = 256 << 20;
const MAX_ROWS: usize = 2_000_000;
const TOP: usize = 200;
const PRESETS: &[&str] = &[
    "artist",
    "album_artist",
    "album",
    "title",
    "year",
    "date",
    "genre",
    "subgenre",
    "style",
    "mood",
    "rating",
    "grouping",
    "tags",
    "composer",
    "conductor",
    "performer",
    "lyricist",
    "producer",
    "label",
    "publisher",
    "country",
    "language",
    "bpm",
    "key",
    "edition",
    "catalog_number",
    "comment",
    "codec",
    "sample_rate",
    "channels",
    "bits",
    "duration",
    "size",
    "mime",
    "disc_no",
    "track_no",
];
const PUBLIC: &[&str] = &[
    "artist",
    "album_artist",
    "album",
    "title",
    "year",
    "edition",
    "size",
    "mime",
    "disc_no",
    "track_no",
];
const AUDIO: &[&str] = &[
    "codec",
    "sample_rate",
    "channels",
    "bits",
    "duration",
    "bit_rate",
];

type Text = Arc<str>;
type Values = Arc<[Text]>;

fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn key(raw: &str) -> Result<String> {
    if raw.len() > 256 || raw.chars().any(char::is_control) {
        return Err(BAD);
    }
    let mut name = String::new();
    let mut separator = false;
    for c in raw.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if separator && !name.is_empty() {
                name.push('_');
            }
            name.push(c);
            separator = false;
        } else if matches!(c, '-' | '_' | '.' | ' ') {
            separator = true;
        } else {
            return Err(BAD);
        }
    }
    if name.is_empty() || name.len() > 64 {
        return Err(BAD);
    }
    let normal = match name.as_str() {
        "albumartist" => "album_artist",
        "albumartistsort" => "album_artist_sort",
        "recordlabel" | "record_label" => "label",
        "catalognumber" => "catalog_number",
        "originaldate" => "original_date",
        "tracknumber" => "track_number",
        "discnumber" => "disc_number",
        "samplerate" | "audio_sample_rate" => "sample_rate",
        "bitdepth" | "bit_depth" | "bits_per_sample" | "audio_bits" => "bits",
        "bitrate" | "audio_bit_rate" => "bit_rate",
        "audio_codec" => "codec",
        "audio_duration" => "duration",
        "audio_channels" => "channels",
        "initialkey" | "initial_key" => "key",
        _ => return Ok(name),
    };
    Ok(normal.to_string())
}

fn metadata(k: &str) -> bool {
    !AUDIO.contains(&k)
        && !matches!(
            k,
            "id" | "seq"
                | "path"
                | "root"
                | "signature"
                | "sig"
                | "version"
                | "sha256"
                | "release"
                | "cover"
                | "audio"
                | "size"
                | "mime"
                | "disc_no"
                | "track_no"
                | "picture"
                | "metadata_block_picture"
                | "coverart"
                | "cover_art"
                | "uslt"
                | "lrc"
                | "synchronized_lyrics"
                | "unsynced_lyrics"
                | "constructor"
                | "prototype"
                | "proto"
        )
        && !k.contains("lyrics")
}

fn text<'a>(obj: &'a Value, name: &str) -> Result<&'a str> {
    obj.get(name).and_then(Value::as_str).ok_or(BAD)
}

fn optional<'a>(obj: &'a Value, name: &str) -> Result<&'a str> {
    match obj.get(name) {
        None => Ok(""),
        Some(v) => v
            .as_str()
            .filter(|s| s.len() <= MAX_VALUE_BYTES && !s.contains('\0'))
            .ok_or(BAD),
    }
}

fn fold(value: &str) -> String {
    value.trim().to_lowercase()
}

fn usable(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_VALUE_BYTES && !value.contains('\0')
}

// Each string lives once, in a UTF-8 buffer. A slot is a one-based code,
// never a truncated hash. Check the actual bytes on every collision.
#[derive(Default)]
struct Pool {
    bytes: String,
    ends: Vec<u32>,
    slots: Vec<u32>,
    hasher: std::collections::hash_map::RandomState,
}

impl Pool {
    fn len(&self) -> usize {
        self.ends.len()
    }

    fn at(&self, code: u32) -> &str {
        let i = code as usize;
        // All codes are generated here and offsets are UTF-8 boundaries.
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.bytes[start as usize..self.ends[i] as usize]
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).map(|i| self.at(i as u32))
    }

    fn slot(&self, value: &str) -> usize {
        use std::hash::BuildHasher;
        let mask = self.slots.len() - 1;
        let mut i = self.hasher.hash_one(value) as usize & mask;
        while self.slots[i] != 0 && self.at(self.slots[i] - 1) != value {
            i = (i + 1) & mask;
        }
        i
    }

    fn get(&self, value: &str) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        self.slots[self.slot(value)].checked_sub(1)
    }

    fn intern(&mut self, value: &str) -> u32 {
        if (self.len() + 1) * 4 > self.slots.len() * 3 {
            self.slots = vec![0; (self.slots.len() * 2).max(8)];
            for code in 0..self.len() as u32 {
                let slot = self.slot(self.at(code));
                self.slots[slot] = code + 1;
            }
        }
        let slot = self.slot(value);
        if self.slots[slot] == 0 {
            // Input budgets cap IDs, dictionary bytes and distinct values
            // at well below 2^32. No offsets come from the overlay file.
            self.bytes.push_str(value);
            self.ends.push(self.bytes.len() as u32);
            self.slots[slot] = self.ends.len() as u32;
        }
        self.slots[slot] - 1
    }
}

// Codes widen only when the field's dictionary requires it. The row number
// is implicit until the first missing row or second value in a row.
#[derive(Default)]
struct Column {
    labels: Pool,
    rows: Option<Vec<u32>>,
    codes: Vec<u8>,
}

impl Column {
    fn width(&self) -> usize {
        match self.labels.len() {
            0..=256 => 1,
            257..=65536 => 2,
            _ => 4,
        }
    }

    fn len(&self) -> usize {
        self.codes.len() / self.width()
    }

    fn code(&self, n: usize) -> u32 {
        let width = self.width();
        Self::unpack(&self.codes[n * width..(n + 1) * width])
    }

    fn unpack(bytes: &[u8]) -> u32 {
        match bytes {
            [a] => *a as u32,
            [a, b] => u16::from_le_bytes([*a, *b]) as u32,
            _ => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        }
    }

    fn push(&mut self, row: u32, value: &str) {
        let n = self.len();
        if self.rows.is_none() && row as usize != n {
            self.rows = Some((0..n as u32).collect());
        }
        if let Some(rows) = &mut self.rows {
            rows.push(row);
        }
        let before = self.width();
        let code = self.labels.intern(value);
        let width = self.width();
        if before != width {
            self.codes.resize(n * width, 0);
            for i in (0..n).rev() {
                self.codes
                    .copy_within(i * before..(i + 1) * before, i * width);
                self.codes[i * width + before..(i + 1) * width].fill(0);
            }
        }
        self.codes.extend_from_slice(&code.to_le_bytes()[..width]);
    }

    fn row(&self, row: u32) -> impl Iterator<Item = &str> {
        let range = match &self.rows {
            Some(rows) => rows.partition_point(|&r| r < row)..rows.partition_point(|&r| r <= row),
            None => (row as usize)..(row as usize + 1).min(self.len()),
        };
        range.map(|i| self.labels.at(self.code(i)))
    }

    fn visit<'a, T: Copy>(
        &'a self,
        skip: &[u64],
        prepare: &mut impl FnMut(&'a str) -> T,
        emit: &mut impl FnMut(usize, T),
    ) {
        let scores: Vec<_> = self.labels.iter().map(prepare).collect();
        for (i, bytes) in self.codes.chunks_exact(self.width()).enumerate() {
            let row = self.rows.as_ref().map_or(i, |v| v[i] as usize);
            if !skip
                .get(row / 64)
                .is_some_and(|word| word & (1 << (row % 64)) != 0)
            {
                emit(row, scores[Self::unpack(bytes) as usize]);
            }
        }
    }
}

// Overlay groups store one ordered value list plus the stable IDs of any
// disconnected copies. Present copies need only (row, group) pairs in RAM.
#[derive(Default)]
struct Patch {
    groups: Vec<Values>,
    rows: Vec<(u32, u32)>,
    absent: BTreeMap<u32, String>,
    mask: Vec<u64>,
}

impl Patch {
    fn group(&self, row: u32) -> Option<&Values> {
        let i = self.rows.binary_search_by_key(&row, |p| p.0).ok()?;
        Some(&self.groups[self.rows[i].1 as usize])
    }

    fn add(&mut self, row: u32, group: u32) {
        let i = row as usize / 64;
        if self.mask.len() <= i {
            self.mask.resize(i + 1, 0);
        }
        self.mask[i] |= 1 << (row % 64);
        self.rows.push((row, group));
    }

    fn visit<'a, T: Copy>(
        &'a self,
        prepare: &mut impl FnMut(&'a str) -> T,
        emit: &mut impl FnMut(usize, T),
    ) {
        let mut ends = Vec::with_capacity(self.groups.len() + 1);
        let mut scores = Vec::new();
        ends.push(0);
        for group in &self.groups {
            for label in group.iter() {
                scores.push(prepare(label));
            }
            ends.push(scores.len());
        }
        for &(row, group) in &self.rows {
            let g = group as usize;
            for &score in &scores[ends[g]..ends[g + 1]] {
                emit(row as usize, score);
            }
        }
    }
}
#[derive(Clone, Default)]
struct Overlay {
    revision: String,
    fields: BTreeMap<String, Arc<Patch>>,
}

#[derive(Default)]
struct Cache {
    stamp: String,
    state: Arc<Overlay>,
}

#[derive(Default)]
pub struct Organizer {
    ids: Pool,
    fields: BTreeMap<String, Column>,
    postings: usize,
    dictionary_bytes: usize,
    fingerprint: Vec<u8>,
    cache: Mutex<Cache>,
}

impl Organizer {
    pub fn new() -> Self {
        Self::default()
    }

    // A bounded hash chain ties previews to this catalog even in standalone
    // use without a library file. Component lengths prevent ambiguous joins.
    fn fingerprint(&mut self, value: &str) {
        self.fingerprint
            .extend_from_slice(&(value.len() as u32).to_le_bytes());
        self.fingerprint.extend_from_slice(value.as_bytes());
        if self.fingerprint.len() >= 65536 {
            self.fingerprint = sha256(&self.fingerprint).into_bytes();
        }
    }

    pub fn add(&mut self, id: &str, data: &Value, tags: &Value) -> Result<()> {
        if !valid_id(id) || self.ids.get(id).is_some() || !matches!(data, Value::Object(_)) {
            return Err(BAD);
        }
        if self.ids.len() >= MAX_ROWS {
            return Err("range");
        }
        let tags = match tags {
            Value::Object(tags) => Some(tags),
            Value::Null => None,
            _ => return Err(BAD),
        };
        let mut fields: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (raw, values) in tags.into_iter().flatten() {
            let Ok(k) = key(raw) else { continue };
            if !metadata(&k) {
                continue;
            }
            let Some(items) = values.as_array() else {
                continue;
            };
            let mut strings = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| usable(s))
                .peekable();
            if strings.peek().is_none() {
                continue;
            }
            let list = fields.entry(k).or_default();
            for s in strings {
                if !list.contains(&s) {
                    if list.len() >= MAX_VALUES {
                        return Err("range");
                    }
                    list.push(s);
                }
            }
        }
        for (obj, names) in [
            (data, PUBLIC),
            (data.get("audio").unwrap_or(&Value::Null), AUDIO),
        ] {
            for &name in names {
                if fields.contains_key(name) {
                    continue;
                }
                if let Some(Value::Str(s) | Value::Num(s)) = obj.get(name) {
                    let value = s.trim();
                    if usable(value) && !(matches!(name, "disc_no" | "track_no") && value == "0") {
                        fields.insert(name.to_string(), vec![value]);
                    }
                }
            }
        }
        let count = fields.values().map(Vec::len).sum::<usize>();
        let new_keys = fields
            .keys()
            .filter(|k| !self.fields.contains_key(*k))
            .count();
        // Bound high-cardinality fields separately from the compact postings.
        // Budget for each label's allocation and dictionary entries as well.
        let mut bytes = self.dictionary_bytes;
        for (field, labels) in &fields {
            let column = self.fields.get(field);
            for &label in labels {
                if !column.is_some_and(|col| col.labels.get(label).is_some()) {
                    bytes = bytes.checked_add(16 + label.len()).ok_or("range")?;
                }
            }
        }
        if self.postings + count > MAX_POSTINGS
            || self.fields.len() + new_keys > MAX_COLUMNS
            || bytes > MAX_DICTIONARY
        {
            return Err("range");
        }
        // If rows are appended after a read, previously absent copy IDs
        // must be rebound before any subsequent preview or edit.
        let cache = self.cache.get_mut().map_err(|_| IO)?;
        if !cache.stamp.is_empty() {
            *cache = Cache::default();
        }
        self.dictionary_bytes = bytes;
        let row = self.ids.intern(id);
        self.postings += count;
        self.fingerprint(id);
        self.fingerprint(data.get("version").and_then(Value::as_str).unwrap_or(""));
        for (k, values) in fields {
            self.fingerprint(&k);
            for value in &values {
                self.fingerprint(value);
            }
            self.fingerprint("");
            let col = self.fields.entry(k).or_default();
            for value in values {
                col.push(row, value);
            }
        }
        self.fingerprint("");
        Ok(())
    }

    // Overlay rows are specific to this catalog's ID order.
    fn visit<'a, T: Copy>(
        &'a self,
        state: &'a Overlay,
        field: &str,
        mut prepare: impl FnMut(&'a str) -> T,
        mut emit: impl FnMut(usize, T),
    ) {
        let patch = state.fields.get(field);
        let skip = patch.map_or(&[][..], |p| p.mask.as_slice());
        if let Some(base) = self.fields.get(field) {
            base.visit(skip, &mut prepare, &mut emit);
        }
        if let Some(p) = patch {
            p.visit(&mut prepare, &mut emit);
        }
    }
}

// An empty override hides a field. An absent override exposes the catalog.
fn edit_values(value: &Value) -> Result<Vec<Text>> {
    let items = value
        .as_array()
        .filter(|v| v.len() <= MAX_VALUES)
        .ok_or(BAD)?;
    let mut values = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let s = item.as_str().ok_or(BAD)?.trim();
        if !usable(s) {
            return Err(BAD);
        }
        if seen.insert(fold(s)) {
            values.push(s.into());
        }
    }
    Ok(values)
}

fn state_mode(mode: u32, same_group: bool) -> bool {
    // The dedicated state volume uses setgid and MPX's own group. The
    // writer lock and published overlay still have owner-only access.
    mode & 0o077 == 0 || (same_group && mode & 0o7777 == 0o2770)
}

fn check_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    extern "C" {
        fn geteuid() -> u32;
        fn getegid() -> u32;
    }
    let m = dir.symlink_metadata().map_err(|_| IO)?;
    if !m.is_dir()
        || m.uid() != unsafe { geteuid() }
        || !state_mode(m.mode(), m.gid() == unsafe { getegid() })
        || dir.canonicalize().map_err(|_| IO)? != dir
    {
        return Err(IO);
    }
    Ok(())
}

fn snapshot(path: &Path) -> Result<(String, Option<File>)> {
    match storage::private_file(path) {
        Ok(f) => Ok((storage::signature(&f.metadata().map_err(|_| IO)?), Some(f))),
        Err("missing") => Ok((String::new(), None)),
        Err(e) => Err(e),
    }
}

impl Organizer {
    // One line per distinct (field, value list), followed by a space-delimited
    // list of validated opaque IDs. Repeating one edit over 100k copies need
    // not repeat the metadata 100k times. Keep absent copies across rescans.
    fn decode(&self, bytes: &str) -> Result<Overlay> {
        let (revision, body) = bytes.split_once('\n').ok_or(IO)?;
        if revision.len() != 64 || sha256(body.as_bytes()) != revision {
            return Err(IO);
        }
        let (header, lines) = body.split_once('\n').ok_or(IO)?;
        let (magic, nonce) = header.split_once(' ').ok_or(IO)?;
        if magic != MAGIC || nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(IO);
        }
        let mut fields: BTreeMap<String, Patch> = BTreeMap::new();
        let mut cells = 0;
        let mut postings = 0;
        for line in lines.lines() {
            let (field, rest) = line.split_once('\t').ok_or(IO)?;
            if !metadata(field) || key(field)? != field {
                return Err(IO);
            }
            let (json, ids) = rest.split_once('\t').ok_or(IO)?;
            if json.len() > MAX_VALUES * (MAX_VALUE_BYTES * 6 + 4) + 2 {
                return Err(IO);
            }
            let values: Values = edit_values(&json::parse(json)?)?.into();
            if !fields.contains_key(field) && fields.len() >= MAX_EDITS {
                return Err(IO);
            }
            let patch = fields.entry(field.into()).or_default();
            let group = patch.groups.len() as u32;
            for id in ids.split(' ') {
                cells += 1;
                postings += values.len();
                if !valid_id(id) || cells > MAX_CELLS || postings > MAX_POSTINGS / 4 {
                    return Err(IO);
                }
                if let Some(row) = self.ids.get(id) {
                    patch.add(row, group);
                } else {
                    let stored = patch.absent.entry(group).or_default();
                    if !stored.is_empty() {
                        stored.push(' ');
                    }
                    stored.push_str(id);
                }
            }
            patch.groups.push(values);
        }
        for patch in fields.values_mut() {
            patch.rows.sort_unstable();
            if patch.rows.windows(2).any(|w| w[0].0 == w[1].0) {
                return Err(IO);
            }
            let mut absent: Vec<_> = patch.absent.values().flat_map(|s| s.split(' ')).collect();
            absent.sort_unstable();
            if absent.windows(2).any(|w| w[0] == w[1]) {
                return Err(IO);
            }
        }
        Ok(Overlay {
            revision: revision.into(),
            fields: fields.into_iter().map(|(k, v)| (k, Arc::new(v))).collect(),
        })
    }
    fn load(&self, dir: &Path) -> Result<Arc<Overlay>> {
        check_dir(dir)?;
        let mut cache = self.cache.lock().map_err(|_| IO)?;
        let (stamp, file) = snapshot(&dir.join(OVERLAY))?;
        if cache.stamp != stamp {
            let state = if let Some(f) = file {
                let mut bytes = String::new();
                f.take(MAX_FILE as u64 + 1)
                    .read_to_string(&mut bytes)
                    .map_err(|_| IO)?;
                if bytes.len() > MAX_FILE {
                    return Err(IO);
                }
                self.decode(&bytes).map_err(|_| IO)?
            } else {
                Overlay::default()
            };
            *cache = Cache {
                stamp,
                state: Arc::new(state),
            };
        }
        Ok(cache.state.clone())
    }

    fn save(&self, dir: &Path, mut state: Overlay) -> Result<Arc<Overlay>> {
        if state.fields.len() > MAX_EDITS {
            return Err("range");
        }
        let mut body = format!("{MAGIC} {}\n", storage::nonce()?);
        let mut cells = 0;
        let mut postings = 0;
        for (field, patch) in &state.fields {
            let mut members = vec![Vec::new(); patch.groups.len()];
            for &(row, group) in &patch.rows {
                members[group as usize].push(row);
            }
            for (g, (values, rows)) in patch.groups.iter().zip(members).enumerate() {
                let absent = patch.absent.get(&(g as u32));
                let n = rows.len() + absent.map_or(0, |s| s.split(' ').count());
                cells += n;
                postings += n * values.len();
                if cells > MAX_CELLS || postings > MAX_POSTINGS / 4 {
                    return Err("range");
                }
                let json = Value::Array(values.iter().map(|s| Value::from(s.as_ref())).collect())
                    .stringify();
                body.push_str(field);
                body.push('\t');
                body.push_str(&json);
                body.push('\t');
                if let Some(ids) = absent {
                    if body.len() + ids.len() + 66 > MAX_FILE {
                        return Err("range");
                    }
                    body.push_str(ids);
                }
                for (i, row) in rows.iter().enumerate() {
                    if i != 0 || absent.is_some() {
                        body.push(' ');
                    }
                    body.push_str(self.ids.at(*row));
                    if body.len() + 66 > MAX_FILE {
                        return Err("range");
                    }
                }
                body.push('\n');
            }
        }
        let path = dir.join(OVERLAY);
        let mut cache = self.cache.lock().map_err(|_| IO)?;
        if state.revision != cache.state.revision || snapshot(&path)?.0 != cache.stamp {
            return Err(CHANGED);
        }
        state.revision = sha256(body.as_bytes());
        storage::publish(&path, |f| {
            writeln!(f, "{}", state.revision)
                .and_then(|_| f.write_all(body.as_bytes()))
                .map_err(|_| IO)
        })?;
        let state = Arc::new(state);
        *cache = Cache {
            stamp: snapshot(&path)?.0,
            state: state.clone(),
        };
        Ok(state)
    }

    pub fn tags(&self, dir: &Path, id: &str, base: &Value) -> Result<Value> {
        let row = self.ids.get(id).ok_or("missing")?;
        let mut out = match base {
            Value::Object(tags) => tags.clone(),
            Value::Null => BTreeMap::new(),
            _ => return Err(BAD),
        };
        let state = self.load(dir)?;
        for (field, patch) in &state.fields {
            if let Some(values) = patch.group(row) {
                out.retain(|k, _| key(k).as_ref().ok() != Some(field));
                if !values.is_empty() {
                    out.insert(
                        field.clone(),
                        Value::Array(values.iter().map(|s| Value::from(s.as_ref())).collect()),
                    );
                }
            }
        }
        Ok(Value::Object(out))
    }
}

struct Selection {
    rows: Vec<bool>,
    total: usize,
    revision: String,
}

struct View {
    field: String,
    find: String,
    after: usize,
    limit: usize,
}

impl View {
    fn parse(req: &Value) -> Result<Self> {
        if text(req, "op")? != "organize" {
            return Err(BAD);
        }
        let number = |k, default| match req.get(k) {
            Some(v) => v.as_u64().ok_or(BAD),
            None => Ok(default),
        };
        let limit = number("limit", 48)?;
        if !(1..=200).contains(&limit) {
            return Err(BAD);
        }
        Ok(Self {
            field: key(text(req, "field")?)?,
            find: fold(optional(req, "find")?),
            after: usize::try_from(number("after", 0)?).map_err(|_| BAD)?,
            limit: limit as usize,
        })
    }
}

impl Organizer {
    fn select(&self, state: &Overlay, req: &Value, catalog: &str) -> Result<Selection> {
        let filters = match req.get("filters") {
            Some(v) => v.as_array().filter(|f| f.len() <= 32).ok_or(BAD)?,
            None => &[],
        };
        let query = fold(optional(req, "query")?);
        let terms: Vec<_> = query.split_whitespace().collect();
        if terms.len() > 16 {
            return Err(BAD);
        }
        let mut rows = vec![true; self.ids.len()];
        for filter in filters {
            let field = key(text(filter, "field")?)?;
            let op = text(filter, "op")?;
            if !matches!(op, "is" | "has" | "missing" | "greater" | "less") {
                return Err(BAD);
            }
            if op != "missing" && filter.get("value").is_none() {
                return Err(BAD);
            }
            let value = fold(optional(filter, "value")?);
            let missing = op == "missing" || (op == "is" && value.is_empty());
            let threshold = if matches!(op, "greater" | "less") {
                if value.is_empty() {
                    return Err(BAD);
                }
                match value.parse::<f64>() {
                    Ok(n) if n.is_finite() => Some(n),
                    Ok(_) => return Err(BAD),
                    Err(_) => None,
                }
            } else {
                None
            };
            let mut matched = vec![false; rows.len()];
            self.visit(
                state,
                &field,
                |raw| {
                    if missing {
                        return true;
                    }
                    if let Some(n) = threshold {
                        return raw.parse::<f64>().is_ok_and(|x| {
                            x.is_finite() && if op == "greater" { x > n } else { x < n }
                        });
                    }
                    let label = fold(raw);
                    match op {
                        "is" => label == value,
                        "has" => label.contains(&value),
                        "greater" => label > value,
                        "less" => label < value,
                        _ => false,
                    }
                },
                |row, hit| matched[row] |= hit,
            );
            for (keep, hit) in rows.iter_mut().zip(matched) {
                *keep &= hit != missing;
            }
        }
        if !terms.is_empty() {
            // Score each distinct value once, then OR its matching terms into
            // the row. Terms can match across fields or separate tag values.
            let mut found = vec![0u16; rows.len()];
            let all = u16::MAX >> (16 - terms.len());
            for field in self.fields.keys().chain(
                state
                    .fields
                    .keys()
                    .filter(|k| !self.fields.contains_key(*k)),
            ) {
                self.visit(
                    state,
                    field,
                    |raw| {
                        let label = fold(raw);
                        let mut mask = 0u16;
                        for (i, term) in terms.iter().enumerate() {
                            if label.contains(term) {
                                mask |= 1 << i;
                            }
                        }
                        mask
                    },
                    |row, mask| found[row] |= mask,
                );
            }
            for (keep, hits) in rows.iter_mut().zip(found) {
                *keep &= hits == all;
            }
        }
        // Bind to filter intent as well as exact membership. Pagination and
        // facet find are presentation controls, not part of the selection.
        let mut binding = object([
            ("catalog", catalog.into()),
            ("index", sha256(&self.fingerprint).into()),
            ("overlay", state.revision.as_str().into()),
            ("query", query.into()),
            ("filters", Value::Array(filters.to_vec())),
        ])
        .stringify()
        .into_bytes();
        let mut total = 0;
        for (i, &keep) in rows.iter().enumerate() {
            if keep {
                binding.extend_from_slice(&(i as u32).to_le_bytes());
                total += 1;
            }
        }
        Ok(Selection {
            rows,
            total,
            revision: sha256(&binding),
        })
    }

    fn facet(&self, state: &Overlay, selection: &Selection, view: &View) -> Value {
        // Count a folded label at most once per selected track, even when
        // aliases or multiple original spellings produce distinct postings.
        let mut folded = Pool::default();
        let mut labels = Vec::new();
        let mut counts: Vec<(u32, u32)> = Vec::new();
        let mut present = vec![false; self.ids.len()];
        self.visit(
            state,
            &view.field,
            |raw| {
                let label = fold(raw);
                if !label.contains(&view.find) {
                    return u32::MAX;
                }
                let code = folded.intern(&label);
                if code as usize == labels.len() {
                    labels.push(raw);
                }
                code
            },
            |row, code| {
                if !selection.rows[row] {
                    return;
                }
                present[row] = true;
                if code == u32::MAX {
                    return;
                }
                let i = code as usize;
                if counts.len() <= i {
                    counts.resize(i + 1, (0, u32::MAX));
                }
                let (count, last) = &mut counts[i];
                if *last != row as u32 {
                    *last = row as u32;
                    *count += 1;
                }
            },
        );
        drop(folded);
        let missing = selection.total - present.into_iter().filter(|b| *b).count();
        let show_missing = missing > 0 && view.find.is_empty();
        let limit = TOP - usize::from(show_missing);
        // The least popular item (or last alphabetically) is at the root.
        let mut best = BinaryHeap::with_capacity(TOP);
        for (label, (count, _)) in labels.into_iter().zip(counts) {
            let entry = (Reverse(count), label);
            if count == 0 {
                continue;
            }
            if best.len() < limit {
                best.push(entry);
            } else if let Some(mut worst) = best.peek_mut() {
                if entry < *worst {
                    *worst = entry;
                }
            }
        }
        if show_missing {
            best.push((Reverse(missing as u32), ""));
        }
        Value::Array(
            best.into_sorted_vec()
                .into_iter()
                .map(|(Reverse(n), v)| object([("value", v.into()), ("count", n.into())]))
                .collect(),
        )
    }
    fn response(&self, state: &Overlay, selection: Selection, view: &View) -> Value {
        let mut fields: BTreeSet<&str> = PRESETS.iter().copied().collect();
        fields.insert(&view.field);
        fields.extend(state.fields.keys().map(String::as_str));
        for k in self.fields.keys() {
            if fields.len() >= 256 {
                break;
            }
            fields.insert(k);
        }
        let mut ids = Vec::new();
        let mut last = 0;
        let mut next = Value::Null;
        for (row, &keep) in selection.rows.iter().enumerate().skip(view.after) {
            if !keep {
                continue;
            }
            if ids.len() == view.limit {
                next = Value::from(last);
                break;
            }
            ids.push(Value::from(self.ids.at(row as u32)));
            last = row + 1;
        }
        object([
            (
                "fields",
                Value::Array(fields.into_iter().map(Value::from).collect()),
            ),
            ("values", self.facet(state, &selection, view)),
            ("total", selection.total.into()),
            ("ids", Value::Array(ids)),
            ("next", next),
            ("revision", selection.revision.into()),
        ])
    }
}

impl Organizer {
    fn apply(
        &self,
        state: &Overlay,
        edit: &Value,
        selection: &Selection,
    ) -> Result<Option<Overlay>> {
        let revision = text(edit, "revision")?;
        let total = edit.get("total").and_then(Value::as_u64).ok_or(BAD)?;
        if revision != selection.revision || total != selection.total as u64 {
            return Err(CHANGED);
        }
        let field = key(text(edit, "field")?)?;
        if !metadata(&field) {
            return Err(BAD);
        }
        let mode = text(edit, "mode")?;
        let values: Values = match edit.get("values") {
            Some(v) => edit_values(v)?.into(),
            None if mode == "reset" => Arc::from([]),
            None => return Err(BAD),
        };
        if !matches!(mode, "add" | "set" | "remove" | "reset")
            || (mode == "reset") != values.is_empty()
        {
            return Err(BAD);
        }
        let prior = state.fields.get(&field);
        let base = self.fields.get(&field);
        let names: BTreeSet<_> = values.iter().map(|s| fold(s)).collect();
        let mut patch = Patch::default();
        let mut intern = BTreeMap::<Values, u32>::new();
        let mut groups = Vec::new();
        let mut group = |list: Values| {
            *intern.entry(list.clone()).or_insert_with(|| {
                let n = groups.len() as u32;
                groups.push(list);
                n
            })
        };
        let mut cells = 0;
        let mut postings = 0;
        if let Some(previous) = prior {
            for (&g, ids) in &previous.absent {
                let list = &previous.groups[g as usize];
                let n = ids.split(' ').count();
                cells += n;
                postings += n * list.len();
                let saved = patch.absent.entry(group(list.clone())).or_default();
                if !saved.is_empty() {
                    saved.push(' ');
                }
                saved.push_str(ids);
            }
        }
        let mut changed = false;
        for (i, &keep) in selection.rows.iter().enumerate() {
            let row = i as u32;
            let existing = prior.and_then(|p| p.group(row));
            let result = if !keep {
                existing.cloned()
            } else if mode == "reset" {
                None
            } else if mode == "set" {
                Some(values.clone())
            } else {
                let mut list: Vec<Text> = match existing {
                    Some(group) => group.to_vec(),
                    None => base
                        .into_iter()
                        .flat_map(|c| c.row(row))
                        .map(Text::from)
                        .collect(),
                };
                let mut seen = BTreeSet::new();
                let mut modified = false;
                list.retain(|v| {
                    let label = fold(v);
                    if mode == "remove" && names.contains(&label) {
                        modified = true;
                        false
                    } else {
                        seen.insert(label)
                    }
                });
                if mode == "add" {
                    for v in values.iter() {
                        if seen.insert(fold(v)) {
                            list.push(v.clone());
                            modified = true;
                        }
                    }
                }
                if list.len() > MAX_VALUES {
                    return Err("range");
                }
                if modified {
                    Some(list.into())
                } else {
                    existing.cloned()
                }
            };
            changed |= existing != result.as_ref();
            if let Some(list) = result {
                cells += 1;
                postings += list.len();
                if cells > MAX_CELLS || postings > MAX_POSTINGS / 4 {
                    return Err("range");
                }
                let g = group(list);
                patch.add(row, g);
            }
        }
        if !changed {
            return Ok(None);
        }
        let mut updated = state.clone();
        patch.groups = groups;
        if patch.groups.is_empty() {
            updated.fields.remove(&field);
        } else {
            updated.fields.insert(field, Arc::new(patch));
        }
        Ok(Some(updated))
    }
    pub fn request(&self, dir: &Path, req: &Value) -> Result<Value> {
        let view = View::parse(req)?;
        let catalog = dir.join("library.mpx");
        if let Some(edit) = req.get("edit") {
            check_dir(dir)?;
            // Serialize across processes and also exclude index publication
            // while checking the preview against this catalog generation.
            let writer = dir.join("organize.lock");
            storage::subdir(&writer)?;
            let _writer = storage::lock(&writer).map_err(|_| CHANGED)?;
            let scans = dir.join("art");
            let _scan = if scans.try_exists().map_err(|_| IO)? {
                Some(storage::lock(&scans).map_err(|_| CHANGED)?)
            } else {
                None
            };
            let state = self.load(dir)?;
            let stamp = snapshot(&catalog)?.0;
            let selection = self.select(&state, req, &stamp)?;
            let Some(updated) = self.apply(&state, edit, &selection)? else {
                return Ok(self.response(&state, selection, &view));
            };
            if snapshot(&catalog)?.0 != stamp {
                return Err(CHANGED);
            }
            let saved = self.save(dir, updated)?;
            let refreshed = self.select(&saved, req, &stamp)?;
            return Ok(self.response(&saved, refreshed, &view));
        }
        let stamp = snapshot(&catalog)?.0;
        let state = self.load(dir)?;
        let selection = self.select(&state, req, &stamp)?;
        Ok(self.response(&state, selection, &view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
    use std::path::PathBuf;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("mpx-organize-{}", storage::nonce().unwrap()));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parse(s: &str) -> Value {
        json::parse(s).unwrap()
    }
    fn put(obj: &mut Value, k: &str, v: Value) {
        let Value::Object(map) = obj else { panic!() };
        map.insert(k.into(), v);
    }
    fn tags() -> Value {
        parse(
            r#"{"GENRE":[" Blue ","red","BLUE","red"],"My-Group":["One"],"composer":["X","Y"],"rating":["10"],"lyrics":["excluded"]}"#,
        )
    }
    fn index() -> Organizer {
        let mut o = Organizer::new();
        o.add("a",&parse(r#"{"artist":"Ada","album_artist":"Team","year":"2001","title":"One","audio":{"codec":"flac","sample_rate":48000}}"#),&tags()).unwrap();
        o.add("b",&parse(r#"{"artist":"Bo","album_artist":"Team","year":"2002","title":"Two","audio":{"sample_rate":44100}}"#),
           &parse(r#"{"Genre":["Blue"],"rating":["2"],"album artist":["Team","Extra"]}"#)).unwrap();
        o.add(
            "c",
            &parse(r#"{"artist":"Ada","year":"2003","title":"Three"}"#),
            &parse(r#"{"genre":[" "],"my group":["Two"]}"#),
        )
        .unwrap();
        o
    }
    fn view(field: &str) -> Value {
        object([
            ("op", "organize".into()),
            ("field", field.into()),
            ("filters", Value::Array(vec![])),
        ])
    }
    fn with_filter(field: &str, op: &str, value: &str) -> Value {
        let mut req = view("genre");
        put(
            &mut req,
            "filters",
            Value::Array(vec![object([
                ("field", field.into()),
                ("op", op.into()),
                ("value", value.into()),
            ])]),
        );
        req
    }
    fn edit(req: &Value, preview: &Value, field: &str, mode: &str, values: &[&str]) -> Value {
        let mut command = req.clone();
        put(
            &mut command,
            "edit",
            object([
                ("field", field.into()),
                ("mode", mode.into()),
                (
                    "values",
                    Value::Array(values.iter().copied().map(Value::from).collect()),
                ),
                ("revision", preview.get("revision").unwrap().clone()),
                ("total", preview.get("total").unwrap().clone()),
            ]),
        );
        command
    }

    #[test]
    fn facets_count_tracks_once_and_find_preserves_selection() {
        let dir = Temp::new();
        let org = index();
        let mut req = view("GENRE");
        put(&mut req, "limit", 1usize.into());
        let preview = org.request(&dir.0, &req).unwrap();
        assert_eq!(
            preview.get("values"),
            Some(&parse(
                r#"[{"value":"Blue","count":2},{"value":"","count":1},{"value":"red","count":1}]"#
            ))
        );
        assert_eq!(preview.get("total"), Some(&3usize.into()));
        assert_eq!(preview.get("ids"), Some(&parse(r#"["a"]"#)));
        let keys = preview.get("fields").unwrap().as_array().unwrap();
        for k in ["my_group", "mood", "rating", "sample_rate", "album_artist"] {
            assert!(keys.contains(&k.into()));
        }
        assert!(!keys.contains(&"lyrics".into()));
        put(&mut req, "after", preview.get("next").unwrap().clone());
        put(&mut req, "find", "eD".into());
        let page = org.request(&dir.0, &req).unwrap();
        assert_eq!(page.get("revision"), preview.get("revision"));
        assert_eq!(page.get("ids"), Some(&parse(r#"["b"]"#)));
        assert_eq!(
            page.get("values"),
            Some(&parse(r#"[{"value":"red","count":1}]"#))
        );
        put(&mut req, "after", page.get("next").unwrap().clone());
        let last = org.request(&dir.0, &req).unwrap();
        assert_eq!(last.get("next"), Some(&Value::Null));
        assert_eq!(last.get("ids"), Some(&parse(r#"["c"]"#)));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[test]
    fn query_combines_distinct_values_and_typed_filters() {
        let dir = Temp::new();
        let org = index();
        for (field, op, value, ids) in [
            ("albumartist", "is", "extra", r#"["b"]"#),
            ("my group", "has", "wO", r#"["c"]"#),
            ("genre", "missing", "", r#"["c"]"#),
            ("genre", "is", "", r#"["c"]"#),
            ("unknown", "missing", "", r#"["a","b","c"]"#),
            ("rating", "greater", "3", r#"["a"]"#),
            ("audio.sample_rate", "less", "48000", r#"["b"]"#),
            ("artist", "greater", "Ada", r#"["b"]"#),
        ] {
            assert_eq!(
                org.request(&dir.0, &with_filter(field, op, value))
                    .unwrap()
                    .get("ids"),
                Some(&parse(ids))
            );
        }
        let req = parse(
            r#"{"op":"organize","field":"genre","query":"TEAM x REd","filters":[{"field":"year","op":"less","value":"2003"},{"field":"artist","op":"is","value":"ada"}]}"#,
        );
        assert_eq!(
            org.request(&dir.0, &req).unwrap().get("ids"),
            Some(&parse(r#"["a"]"#))
        );
    }

    #[test]
    fn all_matching_pages_edit_once_across_process_views_and_rescan() {
        let dir = Temp::new();
        let a = index();
        let b = index();
        let mut req = with_filter("genre", "is", "Blue");
        put(&mut req, "limit", 1usize.into());
        let before = b.request(&dir.0, &req).unwrap();
        assert_eq!(before.get("total"), Some(&2usize.into()));
        let add = edit(&req, &before, "My Group", "add", &["One", " two ", "TWO"]);
        let after = a.request(&dir.0, &add).unwrap();
        assert_ne!(before.get("revision"), after.get("revision"));
        assert_eq!(b.request(&dir.0, &add), Err(CHANGED));
        let original = tags();
        let merged = b.tags(&dir.0, "a", &original).unwrap();
        assert!(merged.get("My-Group").is_none());
        assert_eq!(merged.get("my_group"), Some(&parse(r#"["One","two"]"#)));
        assert_eq!(merged.get("GENRE"), original.get("GENRE"));
        assert_eq!(original, tags());
        assert_eq!(
            b.tags(&dir.0, "b", &object([])).unwrap().get("my_group"),
            merged.get("my_group")
        );
        assert_eq!(b.tags(&dir.0, "c", &object([])).unwrap(), object([]));
        let mut partial = Organizer::new();
        partial.add("b", &object([]), &object([])).unwrap();
        let all = view("my_group");
        let subset = partial.request(&dir.0, &all).unwrap();
        partial
            .request(&dir.0, &edit(&all, &subset, "my_group", "remove", &["ONE"]))
            .unwrap();
        assert_eq!(
            a.tags(&dir.0, "b", &object([])).unwrap().get("my_group"),
            Some(&parse(r#"["two"]"#))
        );
        assert_eq!(a.tags(&dir.0, "a", &original).unwrap(), merged);
        let latest = a.request(&dir.0, &req).unwrap();
        let reset = a
            .request(&dir.0, &edit(&req, &latest, "MY-GROUP", "reset", &[]))
            .unwrap();
        assert_eq!(b.tags(&dir.0, "a", &original).unwrap(), original);
        assert_eq!(b.tags(&dir.0, "b", &object([])).unwrap(), object([]));
        assert_ne!(reset.get("revision"), before.get("revision"));
        assert_eq!(a.request(&dir.0, &add), Err(CHANGED));
    }

    #[test]
    fn removal_hides_original_and_refreshes_the_filtered_result() {
        let dir = Temp::new();
        let org = index();
        let req = with_filter("genre", "is", "Blue");
        let before = org.request(&dir.0, &req).unwrap();
        let after = org
            .request(&dir.0, &edit(&req, &before, "genre", "remove", &["blue"]))
            .unwrap();
        assert_eq!(after.get("total"), Some(&0usize.into()));
        assert_eq!(
            org.tags(&dir.0, "a", &tags()).unwrap().get("genre"),
            Some(&parse(r#"["red"]"#))
        );
        let blank = with_filter("genre", "missing", "");
        let preview = org.request(&dir.0, &blank).unwrap();
        assert_eq!(preview.get("ids"), Some(&parse(r#"["b","c"]"#)));
        let set = edit(&blank, &preview, "genre", "set", &["new"]);
        assert_eq!(
            org.request(&dir.0, &set).unwrap().get("total"),
            Some(&0usize.into())
        );
        let mut query = view("genre");
        put(&mut query, "query", "new".into());
        assert_eq!(
            org.request(&dir.0, &query).unwrap().get("ids"),
            Some(&parse(r#"["b","c"]"#))
        );
    }

    #[test]
    fn stale_or_invalid_edits_leave_no_published_changes() {
        let dir = Temp::new();
        let org = index();
        let req = with_filter("artist", "is", "Ada");
        let mut preview = org.request(&dir.0, &req).unwrap();
        let swapped = with_filter("genre", "is", "blue");
        assert_eq!(
            org.request(&dir.0, &edit(&swapped, &preview, "rating", "set", &["1"])),
            Err(CHANGED)
        );
        for field in [
            "id",
            "path",
            "../x",
            "audio.codec",
            "sha256",
            "cover",
            "lyrics",
            "",
        ] {
            assert_eq!(
                org.request(&dir.0, &edit(&req, &preview, field, "set", &["1"])),
                Err(BAD)
            );
        }
        let mut cmd = edit(&req, &preview, "rating", "set", &["1"]);
        let mut reindexed = index();
        reindexed.add("d", &object([]), &object([])).unwrap();
        assert_eq!(reindexed.request(&dir.0, &cmd), Err(CHANGED));
        storage::store(&dir.0.join("library.mpx"), b"synthetic").unwrap();
        assert_eq!(org.request(&dir.0, &cmd), Err(CHANGED));
        preview = org.request(&dir.0, &req).unwrap();
        put(&mut preview, "total", 1usize.into());
        cmd = edit(&req, &preview, "rating", "set", &["1"]);
        assert_eq!(org.request(&dir.0, &cmd), Err(CHANGED));
        assert!(!dir.0.join(OVERLAY).exists());
        for (k, bad) in [
            ("limit", 201usize.into()),
            ("limit", 0usize.into()),
            ("after", true.into()),
            ("query", Value::Null),
            ("filters", "invalid".into()),
        ] {
            let mut bad_req = req.clone();
            put(&mut bad_req, k, bad);
            assert_eq!(org.request(&dir.0, &bad_req), Err(BAD));
        }
    }

    #[test]
    fn volume_modes_require_an_owned_private_or_same_group_setgid_directory() {
        assert!(state_mode(0o700, true));
        assert!(state_mode(0o2700, false));
        assert!(state_mode(0o2770, true));
        assert!(!state_mode(0o2770, false));
        assert!(!state_mode(0o770, true));
        for mode in 0..=0o7777 {
            if mode & 2 != 0 {
                assert!(!state_mode(mode, true));
                assert!(!state_mode(mode, false));
            }
        }
    }

    // Darwin may discard S_ISGID on a directory. Exercise the actual
    // setgid volume and inherited child permissions on the deployment OS.
    #[cfg(target_os = "linux")]
    #[test]
    fn same_group_setgid_volume_allows_private_edits() {
        let temp = Temp::new();
        let dir = temp.0.join("volume");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o2770)).unwrap();
        assert_eq!(
            dir.metadata().unwrap().permissions().mode() & 0o7777,
            0o2770
        );
        storage::subdir(&dir.join("art")).unwrap();
        let org = index();
        let req = view("mood");
        let preview = org.request(&dir, &req).unwrap();
        let result = org
            .request(&dir, &edit(&req, &preview, "mood", "set", &["x"]))
            .unwrap();
        assert_eq!(result.get("total"), Some(&3usize.into()));
        assert_eq!(
            index().tags(&dir, "a", &tags()).unwrap().get("mood"),
            Some(&parse(r#"["x"]"#))
        );
        assert_eq!(
            dir.join(OVERLAY).metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            dir.join("organize.lock")
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn two_writers_using_the_same_preview_cannot_both_commit() {
        let temp = Temp::new();
        let dir = &temp.0;
        storage::subdir(&dir.join("art")).unwrap();
        let req = view("mood");
        let first = index();
        let second = index();
        let preview = first.request(dir, &req).unwrap();
        let cmd = edit(&req, &preview, "mood", "set", &["x"]);
        let barrier = std::sync::Barrier::new(2);
        let write = |org: &Organizer| {
            barrier.wait();
            org.request(dir, &cmd)
        };
        std::thread::scope(|scope| {
            let a = scope.spawn(|| write(&first));
            let b = scope.spawn(|| write(&second));
            assert!(matches!(
                (a.join().unwrap(), b.join().unwrap()),
                (Ok(_), Err(CHANGED)) | (Err(CHANGED), Ok(_))
            ));
        });
        assert_eq!(
            index().tags(dir, "a", &tags()).unwrap().get("mood"),
            Some(&parse(r#"["x"]"#))
        );
        let _scan = storage::lock(&dir.join("art")).unwrap();
        let current = first.request(dir, &req).unwrap();
        assert_eq!(
            first.request(dir, &edit(&req, &current, "mood", "reset", &[])),
            Err(CHANGED)
        );
    }

    #[test]
    fn private_only_and_corrupt_overlay_fails_closed() {
        let dir = Temp::new();
        let org = index();
        let req = view("genre");
        let before = org.request(&dir.0, &req).unwrap();
        let cmd = edit(&req, &before, "mood", "set", &["new"]);
        org.request(&dir.0, &cmd).unwrap();
        let file = dir.0.join(OVERLAY);
        let alias = dir.0.join("alias");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        fs::hard_link(&file, &alias).unwrap();
        assert_eq!(org.request(&dir.0, &req), Err(IO));
        fs::remove_file(&alias).unwrap();
        fs::rename(&file, &alias).unwrap();
        symlink(&alias, &file).unwrap();
        assert_eq!(org.request(&dir.0, &cmd), Err(IO));
        fs::remove_file(&file).unwrap();
        fs::rename(&alias, &file).unwrap();
        fs::write(&file, b"corrupt").unwrap();
        assert_eq!(org.request(&dir.0, &cmd), Err(IO));
        assert_eq!(fs::read(&file).unwrap(), b"corrupt");
    }

    #[test]
    #[ignore = "isolated 100k synthetic metadata benchmark"]
    fn synthetic_100k() {
        use std::time::Instant;
        let dir = Temp::new();
        let mut org = Organizer::new();
        let start = Instant::now();
        for i in 0..100_000usize {
            let data = object([
                ("title", format!("item {i:06}").into()),
                ("artist", format!("a{}", i % 2500).into()),
                ("album", format!("bundle {}", i / 10).into()),
                ("album_artist", format!("a{}", i % 2500).into()),
                ("year", format!("{}", 1980 + i % 40).into()),
                (
                    "audio",
                    object([
                        ("codec", "flac".into()),
                        ("sample_rate", 48000usize.into()),
                        ("channels", 2usize.into()),
                    ]),
                ),
            ]);
            let tags = object([
                (
                    "genre",
                    Value::Array(vec![format!("g{}", i % 50).into(), "group".into()]),
                ),
                ("mood", Value::Array(vec![format!("m{}", i % 20).into()])),
            ]);
            org.add(&format!("{i:032x}"), &data, &tags).unwrap();
        }
        let build = start.elapsed();
        assert_eq!(org.postings, 1_100_000);
        assert_eq!(org.fields["genre"].labels.len(), 51);
        assert_eq!(std::mem::size_of::<(u32, u32)>(), 8);
        let start = Instant::now();
        let req = view("genre");
        let preview = org.request(&dir.0, &req).unwrap();
        assert_eq!(preview.get("total"), Some(&100000usize.into()));
        let facet = start.elapsed();
        let start = Instant::now();
        let mut search = with_filter("genre", "is", "g1");
        put(&mut search, "query", "group item".into());
        assert_eq!(
            org.request(&dir.0, &search).unwrap().get("total"),
            Some(&2000usize.into())
        );
        let search_time = start.elapsed();
        let top = org.request(&dir.0, &view("title")).unwrap();
        assert_eq!(top.get("values").unwrap().as_array().unwrap().len(), TOP);
        let start = Instant::now();
        org.request(&dir.0, &edit(&req, &preview, "batch", "set", &["checked"]))
            .unwrap();
        let bulk = start.elapsed();
        let size = dir.0.join(OVERLAY).metadata().unwrap().len();
        assert!(size < 3_400_000);
        drop(org);
        let mut again = Organizer::new();
        again
            .add(&format!("{:032x}", 99999), &object([]), &object([]))
            .unwrap();
        assert_eq!(
            again
                .request(&dir.0, &with_filter("batch", "is", "checked"))
                .unwrap()
                .get("total"),
            Some(&1usize.into())
        );
        println!("100000 rows, build {build:?}, facet {facet:?}, search {search_time:?}, bulk {bulk:?}, overlay {size} bytes");
    }
}
