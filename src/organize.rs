//! Faceted metadata over an immutable catalog. Row numbers are local to this
//! snapshot. Only stable copy IDs cross the overlay's persistence boundary.
use crate::codec::sha256;
use crate::json::{self, object, Value};
use crate::storage::{self, CHANGED, IO};
use crate::Result;
use std::borrow::Cow;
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
    "songwriter",
    "writer",
    "vocalist",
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
    "track_notes",
    "album_notes",
    "artist_notes",
    "artist_bio",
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

// The encoded file limit alone is too late for a bulk Add. Thousands of
// slightly different lists can each contain the same long source strings.
// Charge each distinct vector once, including space for its references,
// allocations and group entry. The file, row and posting caps also apply.
#[derive(Default)]
struct ValueBudget(usize);

impl ValueBudget {
    fn reserve<'a>(&mut self, labels: impl Iterator<Item = &'a str>) -> Result<()> {
        // Each input list already has at most MAX_VALUES bounded strings.
        let bytes = 128 + labels.map(|label| 48 + label.len()).sum::<usize>();
        if bytes > MAX_FILE - self.0 {
            return Err("range");
        }
        self.0 += bytes;
        Ok(())
    }
}

// Borrow labels until the entire edit fits. On failure no per-group copies
// of the source text have been made and the current overlay stays intact.
#[derive(Default)]
struct GroupPlan<'a> {
    groups: BTreeMap<Vec<&'a str>, u32>,
    budget: ValueBudget,
}

impl<'a> GroupPlan<'a> {
    fn intern(&mut self, labels: Vec<&'a str>) -> Result<u32> {
        let next = self.groups.len() as u32;
        match self.groups.entry(labels) {
            std::collections::btree_map::Entry::Occupied(e) => Ok(*e.get()),
            std::collections::btree_map::Entry::Vacant(e) => {
                self.budget.reserve(e.key().iter().copied())?;
                e.insert(next);
                Ok(next)
            }
        }
    }

    fn materialize(self) -> Vec<Values> {
        let mut groups = vec![Values::from([]); self.groups.len()];
        for (labels, group) in self.groups {
            groups[group as usize] = labels.into_iter().map(Text::from).collect();
        }
        groups
    }
}

fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn key(raw: &str) -> Result<String> {
    normalized_key(raw).map(Cow::into_owned)
}

// Most source tags are already lowercase ASCII. Borrow these and fixed
// aliases for the row, keeping Unicode case expansion on the general path.
fn normalized_key(raw: &str) -> Result<Cow<'_, str>> {
    let name = if raw.len() <= 64
        && raw.split('_').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }) {
        Cow::Borrowed(raw)
    } else {
        if raw.len() > 256 || raw.chars().any(char::is_control) {
            return Err(BAD);
        }
        let mut name = String::with_capacity(raw.len().min(64));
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
        Cow::Owned(name)
    };
    let normal = match name.as_ref() {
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
    Ok(Cow::Borrowed(normal))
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
    // Sorted catalog rows whose full source list cannot be reconstructed
    // from this index. Only an explicit replacement or reset is safe.
    incomplete: Vec<u32>,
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
pub(crate) struct Overlay {
    revision: String,
    fields: BTreeMap<String, Arc<Patch>>,
}

#[derive(Default)]
pub(crate) struct Cache {
    stamp: String,
    state: Arc<Overlay>,
}

fn tagged(tags: &Value, names: &[&str]) -> bool {
    names.iter().any(|name| {
        tags.get(name)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|s| !s.trim().is_empty())
    })
}

// The catalog and organizer must agree about which source labels were
// inferred. An empty inherited override also shadows the original label.
#[derive(Clone, Copy)]
pub(crate) struct Inheritance {
    album_artist: bool,
    artist: bool,
    edition: bool,
}

impl Inheritance {
    pub(crate) fn new(tags: &Value) -> Self {
        Self {
            album_artist: !tagged(tags, &["albumartist", "album_artist", "album artist"]),
            artist: !tagged(tags, &["artist", "performer"])
                && tagged(tags, &["albumartist", "album_artist"]),
            edition: !tagged(tags, &["edition", "version"]),
        }
    }

    fn parent(self, field: &str) -> Option<&'static str> {
        match field {
            "album_artist" if self.album_artist => Some("artist"),
            "artist" if self.artist => Some("album_artist"),
            "edition" if self.edition => Some("catalog_number"),
            "year" => Some("date"),
            _ => None,
        }
    }

    pub(crate) fn values<'a>(
        self,
        state: &'a Overlay,
        row: usize,
        field: &str,
    ) -> Option<&'a [Text]> {
        state.values(row, self.parent(field)?)
    }

    fn labels<'a>(
        self,
        state: &'a Overlay,
        row: usize,
        field: &str,
    ) -> Option<impl Iterator<Item = &'a str>> {
        let year = field == "year";
        Some(self.values(state, row, field)?.iter().map(move |v| {
            if year {
                v.char_indices()
                    .nth(4)
                    .map_or(v.as_ref(), |(end, _)| &v[..end])
            } else {
                v.as_ref()
            }
        }))
    }
}

// Stage a row without modifying the dictionaries until all budgets pass.
// A single value needs no heap allocation. Aliases append in source order
// and share one incomplete marker even when a display fallback fills a gap.
#[derive(Default)]
enum RowLabels<'a> {
    #[default]
    Empty,
    One(&'a str),
    Many(Vec<&'a str>),
}

#[derive(Default)]
struct RowField<'a> {
    values: RowLabels<'a>,
    incomplete: bool,
}

impl<'a> RowField<'a> {
    fn labels(&self) -> &[&'a str] {
        match &self.values {
            RowLabels::Empty => &[],
            RowLabels::One(value) => std::slice::from_ref(value),
            RowLabels::Many(values) => values,
        }
    }

    fn extend(&mut self, values: &'a Value) {
        let Some(items) = values.as_array() else {
            self.incomplete |= !matches!(values, Value::Null);
            return;
        };
        for item in items {
            let Some(s) = item.as_str().map(str::trim) else {
                self.incomplete |= !matches!(item, Value::Null);
                continue;
            };
            let labels = self.labels();
            if s.is_empty() || labels.contains(&s) {
                continue;
            }
            if labels.len() == MAX_VALUES {
                self.incomplete = true;
                break;
            }
            if !usable(s) {
                self.incomplete = true;
                continue;
            }
            match &mut self.values {
                RowLabels::Empty => self.values = RowLabels::One(s),
                RowLabels::One(first) => self.values = RowLabels::Many(vec![*first, s]),
                RowLabels::Many(list) => list.push(s),
            }
        }
    }
}

// Cache the displayed buckets. Selection revision already binds the
// snapshot, overlay, filter intent and exact row membership. The page cursor
// and page size change IDs, never bucket counts. Four pages cost at most
// 4 * TOP bounded labels plus their counts and object overhead.
struct Buckets {
    revision: String,
    field: String,
    find: String,
    values: Value,
}

struct WholeRevision {
    prefix: Vec<u8>,
    rows: usize,
    digest: String,
}

#[derive(Default)]
pub struct Organizer {
    snapshot_generation: Option<String>,
    snapshot_stamp: Option<String>,
    buckets: Mutex<Vec<Buckets>>,
    whole: Mutex<Option<WholeRevision>>,
    ids: Pool,
    inheritance: Vec<Inheritance>,
    fields: BTreeMap<String, Column>,
    postings: usize,
    dictionary_bytes: usize,
    fingerprint: Vec<u8>,
    cache: Arc<Mutex<Cache>>,
}

impl Organizer {
    pub fn new() -> Self {
        Self::default()
    }

    // The immutable catalog already verifies every frame and computes a
    // generation over the ordered frame checksums. Standalone organizers
    // have no such authority and must fingerprint every addition themselves.
    pub(crate) fn for_snapshot(generation: &str, stamp: &str) -> Self {
        Self {
            snapshot_generation: Some(generation.into()),
            snapshot_stamp: Some(stamp.into()),
            ..Self::new()
        }
    }

    // Attach only after the catalog and facet rows are in the same ID order.
    pub(crate) fn share_cache(&mut self, cache: &Arc<Mutex<Cache>>) {
        self.cache = Arc::clone(cache);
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
        let inheritance = Inheritance::new(tags);
        let tags = match tags {
            Value::Object(tags) => Some(tags),
            Value::Null => None,
            _ => return Err(BAD),
        };
        let mut fields = BTreeMap::<Cow<'_, str>, RowField<'_>>::new();
        for (raw, values) in tags.into_iter().flatten() {
            let Ok(k) = normalized_key(raw) else { continue };
            if !metadata(&k) {
                continue;
            }
            use std::collections::btree_map::Entry;
            match fields.entry(k) {
                Entry::Occupied(mut entry) => entry.get_mut().extend(values),
                Entry::Vacant(entry) => {
                    let mut field = RowField::default();
                    field.extend(values);
                    if !field.labels().is_empty() || field.incomplete {
                        entry.insert(field);
                    }
                }
            }
            if fields.len() > MAX_COLUMNS {
                return Err("range");
            }
        }
        for (obj, names) in [
            (data, PUBLIC),
            (data.get("audio").unwrap_or(&Value::Null), AUDIO),
        ] {
            for &name in names {
                if let Some(Value::Str(s) | Value::Num(s)) = obj.get(name) {
                    let value = s.trim();
                    if value.is_empty() || (matches!(name, "disc_no" | "track_no") && value == "0")
                    {
                        continue;
                    }
                    let valid = usable(value);
                    if !valid && !metadata(name) {
                        continue;
                    }
                    let field = fields.entry(Cow::Borrowed(name)).or_default();
                    if field.labels().is_empty() {
                        if valid {
                            field.values = RowLabels::One(value);
                        } else {
                            field.incomplete = true;
                        }
                    }
                }
            }
        }
        // Look up each column once during preflight. Charge only new labels.
        let mut bytes = self.dictionary_bytes;
        let mut count = 0;
        let mut new_keys = 0;
        for (name, field) in &fields {
            let column = self.fields.get(name.as_ref());
            new_keys += column.is_none() as usize;
            count += field.labels().len();
            for &label in field.labels() {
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
        let cache = Arc::get_mut(&mut self.cache)
            .ok_or(IO)?
            .get_mut()
            .map_err(|_| IO)?;
        if !cache.stamp.is_empty() {
            *cache = Cache::default();
        }
        self.dictionary_bytes = bytes;
        let row = self.ids.intern(id);
        self.inheritance.push(inheritance);
        self.postings += count;
        if self.snapshot_generation.is_none() {
            self.fingerprint(id);
            self.fingerprint(data.get("version").and_then(Value::as_str).unwrap_or(""));
            for (name, field) in &fields {
                self.fingerprint(name);
                if field.incomplete {
                    self.fingerprint("\0"); // never a usable value
                }
                for value in field.labels() {
                    self.fingerprint(value);
                }
                self.fingerprint("");
            }
            self.fingerprint("");
        }
        for (name, field) in fields {
            let col = match self.fields.get_mut(name.as_ref()) {
                Some(column) => column,
                None => self.fields.entry(name.into_owned()).or_default(),
            };
            if field.incomplete {
                col.incomplete.push(row);
            }
            for value in field.labels() {
                col.push(row, value);
            }
        }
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
        let mut skip = patch.map_or(&[][..], |p| p.mask.as_slice());
        let mut mask;
        // Match filters and previews against the same labels used by edits.
        if !state.is_empty() && matches!(field, "artist" | "album_artist" | "edition" | "year") {
            mask = skip.to_vec();
            for (row, rule) in self.inheritance.iter().enumerate() {
                if let Some(labels) = rule.labels(state, row, field) {
                    if state.values(row, field).is_some() {
                        continue;
                    }
                    if mask.len() <= row / 64 {
                        mask.resize(row / 64 + 1, 0);
                    }
                    mask[row / 64] |= 1 << (row % 64);
                    for label in labels {
                        emit(row, prepare(label));
                    }
                }
            }
            skip = &mask;
        }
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

#[cfg(unix)]
fn state_mode(mode: u32, same_group: bool) -> bool {
    // The dedicated state volume uses setgid and MPX's own group. The
    // writer lock and published overlay still have owner-only access.
    mode & 0o077 == 0 || (same_group && mode & 0o7777 == 0o2770)
}

#[cfg(windows)]
fn check_dir(dir: &Path) -> Result<()> {
    storage::state_fd(dir).map(drop)
}

#[cfg(unix)]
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
        Ok(f) => Ok((storage::file_stamp(&f)?, Some(f))),
        Err("missing") => Ok((String::new(), None)),
        Err(e) => Err(e),
    }
}

impl Overlay {
    // One line per distinct (field, value list), followed by a space-delimited
    // list of validated opaque IDs. Repeating one edit over 100k copies need
    // not repeat the metadata 100k times. Keep absent copies across rescans.
    fn decode(bytes: &str, lookup: impl Fn(&str) -> Option<u32>) -> Result<Overlay> {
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
        let mut budget = ValueBudget::default();
        for line in lines.lines() {
            let (field, rest) = line.split_once('\t').ok_or(IO)?;
            if !metadata(field) || key(field)? != field {
                return Err(IO);
            }
            let (json, ids) = rest.split_once('\t').ok_or(IO)?;
            if json.len() > MAX_VALUES * (MAX_VALUE_BYTES * 6 + 4) + 2 {
                return Err(IO);
            }
            let values = edit_values(&json::parse(json)?)?;
            budget
                .reserve(values.iter().map(AsRef::as_ref))
                .map_err(|_| IO)?;
            let values: Values = values.into();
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
                if let Some(row) = lookup(id) {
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

    // Reading labels should not build the full facet index. Bind the same
    // validated patches directly to the catalog's sequence-ordered ID map.
    pub(crate) fn load(
        cache: &Mutex<Cache>,
        dir: &Path,
        lookup: impl Fn(&str) -> Option<u32>,
    ) -> Result<Arc<Self>> {
        check_dir(dir)?;
        let mut cache = cache.lock().map_err(|_| IO)?;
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
                Self::decode(&bytes, lookup).map_err(|_| IO)?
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

    pub(crate) fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    pub(crate) fn generation(&self, source: &str) -> Option<String> {
        (!self.fields.is_empty()).then(|| sha256(format!("{source}{}", self.revision).as_bytes()))
    }

    pub(crate) fn values(&self, row: usize, field: &str) -> Option<&[Arc<str>]> {
        let patch = self.fields.get(field)?;
        if patch.mask.get(row / 64).copied().unwrap_or(0) & (1 << (row % 64)) == 0 {
            return None;
        }
        patch.group(row as u32).map(AsRef::as_ref)
    }

    pub(crate) fn merge(&self, row: usize, out: &mut BTreeMap<String, Value>) -> Vec<Value> {
        let mut edited = Vec::new();
        for field in self.fields.keys() {
            if let Some(values) = self.values(row, field) {
                if edited.is_empty() {
                    // Strip source aliases together, before adding any projected values.
                    out.retain(|k, _| {
                        key(k)
                            .ok()
                            .is_none_or(|name| self.values(row, &name).is_none())
                    });
                }
                if !values.is_empty() {
                    out.insert(
                        field.clone(),
                        Value::Array(values.iter().map(|s| Value::from(s.as_ref())).collect()),
                    );
                }
                edited.push(Value::from(field.as_str()));
            }
        }
        edited
    }
}

impl Organizer {
    fn load(&self, dir: &Path) -> Result<Arc<Overlay>> {
        Overlay::load(&self.cache, dir, |id| self.ids.get(id))
    }

    fn save(
        &self,
        dir: &Path,
        mut state: Overlay,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<Arc<Overlay>> {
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
        storage::publish_checked(
            &path,
            |f| {
                writeln!(f, "{}", state.revision)
                    .and_then(|_| f.write_all(body.as_bytes()))
                    .map_err(|_| IO)
            },
            |_| validate(),
        )?;
        let state = Arc::new(state);
        *cache = Cache {
            stamp: snapshot(&path)?.0,
            state: state.clone(),
        };
        Ok(state)
    }

    #[cfg(test)]
    fn tags(&self, dir: &Path, id: &str, base: &Value) -> Result<Value> {
        let row = self.ids.get(id).ok_or("missing")?;
        let mut out = match base {
            Value::Object(tags) => tags.clone(),
            Value::Null => BTreeMap::new(),
            _ => return Err(BAD),
        };
        self.load(dir)?.merge(row as usize, &mut out);
        Ok(Value::Object(out))
    }
}

struct Selection {
    rows: Vec<bool>,
    total: usize,
    revision: String,
    credit: Option<&'static str>,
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
    fn selection_revision(
        &self,
        mut binding: Vec<u8>,
        rows: &[bool],
        plain: bool,
    ) -> (usize, String) {
        // Only immutable snapshots may reuse the all-rows suffix 0..len.
        // Verify membership too, so a future exclusion cannot reuse it.
        let eligible = plain
            && self.snapshot_generation.is_some()
            && rows.len() >= 4096
            && rows.iter().all(|&keep| keep);
        let prefix = if eligible {
            if let Ok(cache) = self.whole.try_lock() {
                if let Some(hit) = cache.as_ref() {
                    if hit.rows == rows.len() && hit.prefix == binding {
                        return (hit.rows, hit.digest.clone());
                    }
                }
            }
            Some(binding.clone())
        } else {
            None
        };
        let mut total = 0;
        for (i, &keep) in rows.iter().enumerate() {
            if keep {
                binding.extend_from_slice(&(i as u32).to_le_bytes());
                total += 1;
            }
        }
        let digest = sha256(&binding);
        // Keep one bounded key per organizer. Neither hashing nor serving a
        // page needs to wait for a reader that is replacing the entry.
        if let Some(prefix) = prefix {
            if let Ok(mut cache) = self.whole.try_lock() {
                *cache = Some(WholeRevision {
                    prefix,
                    rows: total,
                    digest: digest.clone(),
                });
            }
        }
        (total, digest)
    }

    fn select(
        &self,
        state: &Overlay,
        req: &Value,
        catalog: &str,
        source_credit: bool,
    ) -> Result<Selection> {
        if self
            .snapshot_stamp
            .as_deref()
            .is_some_and(|stamp| stamp != catalog)
        {
            return Err(CHANGED);
        }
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
        let mut credit = None;
        if let Some(review) = req.get("review") {
            let field = text(review, "role")?;
            if !matches!(field, "songwriter" | "producer" | "lyricist" | "composer")
                || text(req, "field")? != field
                || !terms.is_empty()
                || !filters.is_empty()
                || self.snapshot_generation.as_deref() != Some(text(review, "catalog_generation")?)
            {
                return Err(BAD);
            }
            let names = review.get("values").ok_or(BAD)?;
            let validated = edit_values(names)?;
            if validated.is_empty()
                || validated.len() > 32
                || names
                    .as_array()
                    .ok_or(BAD)?
                    .iter()
                    .map(Value::as_str)
                    .ne(validated.iter().map(|v| Some(v.as_ref())))
            {
                return Err(BAD);
            }
            let row = self.ids.get(text(review, "id")?).ok_or(CHANGED)?;
            rows.fill(false);
            rows[row as usize] = true;
            // Honor the display vocabulary, including plurals and separated
            // spellings. An intentionally hidden field is also a decision.
            credit = Some(
                if source_credit
                    || self.fields.iter().any(|(k, col)| {
                        crate::extra::labeled_credit(k, field, col.row(row))
                            || crate::extra::same_credit(k, field)
                                && (col.incomplete.binary_search(&row).is_ok()
                                    || col.row(row).next().is_some())
                    })
                    || state.fields.keys().any(|k| {
                        k != field
                            && state.values(row as usize, k).is_some_and(|values| {
                                crate::extra::same_credit(k, field)
                                    || crate::extra::labeled_credit(
                                        k,
                                        field,
                                        values.iter().map(AsRef::as_ref),
                                    )
                            })
                    })
                {
                    "occupied"
                } else {
                    match state.values(row as usize, field) {
                        None => "empty",
                        Some(current) if current == validated.as_slice() => "present",
                        Some(_) => "occupied",
                    }
                },
            );
        }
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
        let plain = query.is_empty()
            && filters.is_empty()
            && req.get("review").is_none()
            && req.get("edit").is_none()
            && req.get("sort").is_none()
            && !source_credit;
        let mut binding = object([
            ("catalog", catalog.into()),
            (
                "index",
                self.snapshot_generation
                    .clone()
                    .unwrap_or_else(|| sha256(&self.fingerprint))
                    .into(),
            ),
            ("overlay", state.revision.as_str().into()),
            ("query", query.into()),
            ("filters", Value::Array(filters.to_vec())),
        ])
        .stringify()
        .into_bytes();
        if let Some(review) = req.get("review") {
            // A filtered or library-wide preview can never authorize this edit.
            binding.extend_from_slice(b"\0credit-v1\0");
            binding.extend_from_slice(review.stringify().as_bytes());
        }
        let (total, revision) = self.selection_revision(binding, &rows, plain);
        Ok(Selection {
            rows,
            total,
            credit,
            revision,
        })
    }

    fn facet(&self, state: &Overlay, selection: &Selection, view: &View) -> Value {
        // A miss cannot contribute a bucket. Do not evict a useful ranking.
        if selection.total == 0 {
            return Value::Array(Vec::new());
        }
        let hit = |b: &Buckets| {
            b.revision == selection.revision && b.field == view.field && b.find == view.find
        };
        if let Ok(mut cache) = self.buckets.lock() {
            if let Some(i) = cache.iter().position(hit) {
                let values = cache[i].values.clone();
                cache[i..].rotate_left(1);
                return values;
            }
        }
        // Never hold the mutex while folding or ranking a large column.
        let values = self.rank(state, selection, view);
        if let Ok(mut cache) = self.buckets.lock() {
            if !cache.iter().any(hit) {
                if cache.len() == 4 {
                    cache.remove(0);
                }
                cache.push(Buckets {
                    revision: selection.revision.clone(),
                    field: view.field.clone(),
                    find: view.find.clone(),
                    values: values.clone(),
                });
            }
        }
        values
    }

    fn rank(&self, state: &Overlay, selection: &Selection, view: &View) -> Value {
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
            (
                "credit",
                selection.credit.map(Value::from).unwrap_or(Value::Null),
            ),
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
    ) -> Result<Option<(Overlay, usize)>> {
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
        if matches!(mode, "add" | "remove")
            && base.is_some_and(|c| c.incomplete.iter().any(|&row| selection.rows[row as usize]))
        {
            return Err("range");
        }
        let folded: Vec<_> = values.iter().map(|s| fold(s)).collect();
        let names: BTreeSet<_> = folded.iter().collect();
        let mut patch = Patch::default();
        let mut plan = GroupPlan::default();
        for (other, patch) in &state.fields {
            if *other != field {
                for list in &patch.groups {
                    plan.budget.reserve(list.iter().map(AsRef::as_ref))?;
                }
            }
        }
        let mut cells = 0;
        let mut postings = 0;
        if let Some(previous) = prior {
            for (&g, ids) in &previous.absent {
                let list = &previous.groups[g as usize];
                let n = ids.split(' ').count();
                cells += n;
                postings += n * list.len();
                let group = plan.intern(list.iter().map(AsRef::as_ref).collect())?;
                let saved = patch.absent.entry(group).or_default();
                if !saved.is_empty() {
                    saved.push(' ');
                }
                saved.push_str(ids);
            }
        }
        let mut changed_count = 0;
        for (i, &keep) in selection.rows.iter().enumerate() {
            let row = i as u32;
            let existing = prior.and_then(|p| p.group(row));
            let current = || existing.map(|v| v.iter().map(AsRef::as_ref).collect::<Vec<&str>>());
            let source = || {
                let inherited = self.inheritance[i].labels(state, i, &field);
                let original = base.filter(|_| inherited.is_none());
                inherited
                    .into_iter()
                    .flatten()
                    .chain(original.into_iter().flat_map(|c| c.row(row)))
            };
            let result = if !keep {
                current()
            } else if mode == "reset" {
                None
            } else if mode == "set" {
                // A matching prefix of an incomplete source is still a real
                // replacement. Otherwise avoid pinning an unchanged list.
                if existing.is_none()
                    && !base.is_some_and(|c| c.incomplete.binary_search(&row).is_ok())
                    && source().eq(values.iter().map(|s| s.as_ref()))
                {
                    None
                } else {
                    Some(values.iter().map(AsRef::as_ref).collect())
                }
            } else {
                let mut list = current().unwrap_or_else(|| source().collect());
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
                    // edit_values already deduplicated the requested values.
                    for (v, name) in values.iter().zip(&folded) {
                        if !seen.contains(name) {
                            list.push(v.as_ref());
                            modified = true;
                        }
                    }
                }
                if list.len() > MAX_VALUES {
                    return Err("range");
                }
                if modified {
                    Some(list)
                } else {
                    current()
                }
            };
            let changed = match (existing, &result) {
                (Some(old), Some(new)) => old.iter().map(|s| s.as_ref()).ne(new.iter().copied()),
                (None, None) => false,
                _ => true,
            };
            changed_count += usize::from(changed);
            if let Some(list) = result {
                cells += 1;
                postings += list.len();
                if cells > MAX_CELLS || postings > MAX_POSTINGS / 4 {
                    return Err("range");
                }
                let g = plan.intern(list)?;
                patch.add(row, g);
            }
        }
        if changed_count == 0 {
            return Ok(None);
        }
        let mut updated = state.clone();
        patch.groups = plan.materialize();
        if patch.groups.is_empty() {
            updated.fields.remove(&field);
        } else {
            updated.fields.insert(field, Arc::new(patch));
        }
        Ok(Some((updated, changed_count)))
    }
    #[cfg(test)]
    pub fn request(&self, dir: &Path, req: &Value) -> Result<Value> {
        self.checked_request(dir, req, false, || Ok(()))
    }

    pub(crate) fn checked_request(
        &self,
        dir: &Path,
        req: &Value,
        source_credit: bool,
        validate: impl FnOnce() -> Result<()>,
    ) -> Result<Value> {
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
            let selection = self.select(&state, req, &stamp, source_credit)?;
            if let Some(review) = req.get("review") {
                if text(edit, "field")? != text(review, "role")? || selection.total != 1 {
                    return Err(BAD);
                }
                match (selection.credit, text(edit, "mode")?) {
                    (Some("empty"), "set") if edit.get("values") == review.get("values") => (),
                    (Some("present"), "reset") if edit.get("values").is_none() => (),
                    _ => return Err(CHANGED),
                }
            }
            let (mut response, changed_count) = match self.apply(&state, edit, &selection)? {
                None => (self.response(&state, selection, &view), 0),
                Some((updated, count)) => {
                    if snapshot(&catalog)?.0 != stamp {
                        return Err(CHANGED);
                    }
                    let saved = self.save(dir, updated, || {
                        if snapshot(&catalog)?.0 != stamp {
                            return Err(CHANGED);
                        }
                        validate()
                    })?;
                    let refreshed = self.select(&saved, req, &stamp, source_credit)?;
                    (self.response(&saved, refreshed, &view), count)
                }
            };
            if let Value::Object(ref mut fields) = response {
                fields.insert("changed_count".into(), changed_count.into());
            }
            return Ok(response);
        }
        let stamp = snapshot(&catalog)?.0;
        let state = self.load(dir)?;
        let selection = self.select(&state, req, &stamp, source_credit)?;
        Ok(self.response(&state, selection, &view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale_tests::{group, page_start, Benchmark, SAMPLES};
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
    fn credit_review_is_bound_to_one_blank_copy_and_its_catalog() {
        let dir = Temp::new();
        let mut org = Organizer::for_snapshot("generation", "");
        for (id, tags) in [("a", r#"{"Pro-ducers":["A"]}"#), ("b", "{}"), ("c", "{}")] {
            org.add(id, &parse("{}"), &parse(tags)).unwrap();
        }
        let request = |id: &str| {
            let mut req = view("producer");
            let mut review =
                parse(r#"{"role":"producer","values":["Test"],"catalog_generation":"generation"}"#);
            put(&mut review, "id", id.into());
            put(&mut req, "review", review);
            req
        };
        let a = request("a");
        let occupied = org.request(&dir.0, &a).unwrap();
        assert_eq!(
            occupied.get("credit").and_then(Value::as_str),
            Some("occupied")
        );
        let apply = |target: &Value, preview: &Value, role: &str, name: &str| {
            org.request(&dir.0, &edit(target, preview, role, "set", &[name]))
        };
        assert_eq!(apply(&a, &occupied, "producer", "Test"), Err(CHANGED));
        let b = request("b");
        let preview = org.request(&dir.0, &b).unwrap();
        assert_eq!(preview.get("ids"), Some(&parse(r#"["b"]"#)));
        assert_eq!(
            apply(&request("c"), &preview, "producer", "Test"),
            Err(CHANGED)
        );
        assert_eq!(apply(&b, &preview, "composer", "Test"), Err(BAD));
        assert_eq!(apply(&b, &preview, "producer", "Other"), Err(CHANGED));
        let applied = apply(&b, &preview, "producer", "Test").unwrap();
        assert_eq!(
            applied.get("credit").and_then(Value::as_str),
            Some("present")
        );
        assert_eq!(apply(&b, &preview, "producer", "Test"), Err(CHANGED));
        let c = request("c");
        let ready = org.request(&dir.0, &c).unwrap();
        File::create(dir.0.join("library.mpx"))
            .unwrap()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        assert_eq!(apply(&c, &ready, "producer", "Test"), Err(CHANGED));
    }

    #[test]
    fn borrowed_keys_keep_normalization_and_byte_limits() {
        for (raw, expected) in [
            ("custom_4", "custom_4"),
            ("albumartist", "album_artist"),
            ("audio_sample_rate", "sample_rate"),
            ("record_label", "label"),
        ] {
            assert!(matches!(normalized_key(raw), Ok(Cow::Borrowed(k)) if k == expected));
        }
        assert_eq!(key("_artist__name_").unwrap(), "artist_name");
        assert_eq!(key("　Été._-Σ　").unwrap(), "été_σ");
        assert_eq!(key(&"É".repeat(32)).unwrap(), "é".repeat(32));
        assert_eq!(key(&"É".repeat(33)), Err(BAD));
        assert_eq!(key(&"x".repeat(65)), Err(BAD));
        assert_eq!(key(&format!("{}a", "_".repeat(255))).unwrap(), "a");
        assert_eq!(key(&format!("{}a", "_".repeat(256))), Err(BAD));
        for raw in ["", "_", "a/b", "title\t", "İ"] {
            assert_eq!(key(raw), Err(BAD));
        }
    }

    #[test]
    fn column_limit_counts_partial_fields_but_not_blanks_or_aliases() {
        let mut tags: BTreeMap<_, _> = (1..MAX_COLUMNS)
            .map(|i| (format!("k{i}"), Value::Bool(false)))
            .collect();
        tags.insert("empty".into(), parse(r#"[" ",null]"#));
        tags.insert(
            "album_artist".into(),
            Value::Array(
                (0..MAX_VALUES)
                    .map(|n| Value::from(n.to_string()))
                    .collect(),
            ),
        );
        tags.insert("albumartist".into(), parse(r#"["0"]"#));
        let mut org = Organizer::new();
        let data = parse("{}");
        org.add("a", &data, &Value::Object(tags)).unwrap();
        assert_eq!(org.fields.len(), MAX_COLUMNS);
        assert_eq!(org.postings, MAX_VALUES);
        assert!(org.fields["album_artist"].incomplete.is_empty());
        let before = org.fingerprint.clone();
        assert_eq!(
            org.add("b", &parse(r#"{"title":"Additional"}"#), &Value::Null),
            Err("range")
        );
        assert_eq!(org.ids.len(), 1);
        assert_eq!(org.fingerprint, before);
        org.add("b", &data, &parse(r#"{"albumartist":["B"]}"#))
            .unwrap();
        assert_eq!(org.fields.len(), MAX_COLUMNS);
    }

    #[test]
    fn add_preserves_alias_order_fallbacks_and_fingerprint() {
        let data = parse(
            r#"{"version":"v","album":"Default","title":"Fallback",
            "album_artist":"Ignored","disc_no":0,"audio":{"bits":24,"sample_rate":48000}}"#,
        );
        let tags = parse(
            r#"{
            "ALBUM ARTIST":[" Red ","red","Red",null],"album_artist":["Blue","Red"],
            "albumartist":["Gold",42],"album":[" ",null],"title":false,
            "Record-Label":["A"],"label":["B"," A "],"recordlabel":["C"],
            "bit_depth":["16"],"audio_sample_rate":["ignored"],"lyrics":["ignore"],
            "empty":[null," "],"partial":[false],"ΟΣ":["Σ"],"音--樂":["音色"]
        }"#,
        );
        // The standalone hash chain uses normalized field order, but values
        // follow the original key order, with exact duplicates removed.
        let parts: &[&[&str]] = &[
            &["a", "v"],
            &["album", "Default", ""],
            &["album_artist", "\0", "Red", "red", "Blue", "Gold", ""],
            &["bits", "24", ""],
            &["label", "A", "B", "C", ""],
            &["partial", "\0", ""],
            &["sample_rate", "48000", ""],
            &["title", "\0", "Fallback", ""],
            &["οσ", "Σ", ""],
            &["音_樂", "音色", ""],
            &[""],
        ];
        let mut expected = Vec::new();
        for part in parts.iter().copied().flatten() {
            expected.extend_from_slice(&(part.len() as u32).to_le_bytes());
            expected.extend_from_slice(part.as_bytes());
        }
        for mut org in [Organizer::new(), Organizer::for_snapshot("generation", "")] {
            org.add("a", &data, &tags).unwrap();
            assert_eq!(org.fields.len(), 9);
            assert_eq!(org.postings, 13);
            assert_eq!(
                org.fields["album_artist"].row(0).collect::<Vec<_>>(),
                ["Red", "red", "Blue", "Gold"]
            );
            assert_eq!(
                org.fields["label"].row(0).collect::<Vec<_>>(),
                ["A", "B", "C"]
            );
            for field in ["album_artist", "partial", "title"] {
                assert_eq!(org.fields[field].incomplete, [0]);
            }
            assert!(org.fields["album"].incomplete.is_empty());
            if org.snapshot_generation.is_some() {
                assert!(org.fingerprint.is_empty());
            } else {
                assert_eq!(org.fingerprint, expected);
            }
        }
    }

    #[test]
    fn rejected_rows_leave_budgets_columns_cache_and_fingerprint_untouched() {
        let mut org = Organizer::new();
        let data = parse(r#"{"title":"Existing"}"#);
        org.add("a", &data, &Value::Null).unwrap();
        let previous = org.fingerprint.clone();
        org.cache.lock().unwrap().stamp = "original".into();
        let tags = parse(r#"{"Genre":["Jazz",false],"genre":["Jazz"]}"#);
        let charge = 16 + "Jazz".len();
        for (postings, bytes) in [
            (MAX_POSTINGS - 1, MAX_DICTIONARY - charge),
            (MAX_POSTINGS - 2, MAX_DICTIONARY - charge + 1),
        ] {
            org.postings = postings;
            org.dictionary_bytes = bytes;
            assert_eq!(org.add("b", &data, &tags), Err("range"));
            assert_eq!((org.postings, org.dictionary_bytes), (postings, bytes));
            assert_eq!(
                (org.ids.len(), org.inheritance.len(), org.fields.len()),
                (1, 1, 1)
            );
            assert_eq!(org.fields["title"].len(), 1);
            assert_eq!(org.fingerprint, previous);
            assert_eq!(org.cache.lock().unwrap().stamp, "original");
        }
        org.dictionary_bytes = MAX_DICTIONARY - charge;
        org.add("b", &data, &tags).unwrap();
        assert_eq!(
            (org.postings, org.dictionary_bytes),
            (MAX_POSTINGS, MAX_DICTIONARY)
        );
        assert_eq!(org.fields["genre"].incomplete, [1]);
        assert!(org.cache.lock().unwrap().stamp.is_empty());
    }

    #[test]
    fn empty_selections_preserve_rankings_without_losing_query_identity() -> Result<()> {
        let dir = Temp::new();
        let org = index();
        let request = |q| org.request(&dir.0, &q);
        let order = || {
            org.buckets
                .lock()
                .unwrap()
                .iter()
                .map(|b| b.field.clone())
                .collect::<Vec<_>>()
        };
        let first = request(view("title"))?;
        for field in ["genre", "artist", "year"] {
            request(view(field))?;
        }
        let warm = ["title", "genre", "artist", "year"];
        assert_eq!(order(), warm);
        let mut absent = view("title");
        put(&mut absent, "query", "absent".into());
        let mut previous = None;
        for mut req in [absent.clone(), with_filter("genre", "is", "absent")] {
            put(&mut req, "after", 1usize.into());
            let miss = request(req.clone())?;
            assert_eq!(miss.get("total"), Some(&0usize.into()));
            assert_eq!(miss.get("next"), Some(&Value::Null));
            for key in ["ids", "values"] {
                assert_eq!(miss.get(key), Some(&Value::Array(Vec::new())));
            }
            assert_eq!(order(), warm);
            let revision = text(&miss, "revision")?.to_owned();
            assert_ne!(previous.as_ref(), Some(&revision));
            previous = Some(revision);
            put(&mut req, "after", 0usize.into());
            assert_eq!(request(req)?, miss);
        }
        for (key, value) in [
            ("after", parse("-1")),
            ("after", parse("1.5")),
            ("after", true.into()),
            ("after", "1".into()),
            ("limit", 0usize.into()),
            ("limit", 201usize.into()),
            ("query", Value::Null),
            ("find", true.into()),
            ("filters", "invalid".into()),
        ] {
            let mut invalid = absent.clone();
            put(&mut invalid, key, value);
            assert_eq!(request(invalid), Err(BAD), "{key}");
            assert_eq!(order(), warm);
        }
        #[cfg(target_pointer_width = "64")]
        {
            let mut far = absent.clone();
            put(&mut far, "after", parse("18446744073709551615"));
            assert_eq!(request(far)?, request(absent.clone())?);
            assert_eq!(order(), warm);
        }
        // An empty page can still belong to a nonempty selection.
        let mut page = view("title");
        put(&mut page, "after", 3usize.into());
        let end = request(page.clone())?;
        assert_eq!(end.get("ids"), Some(&Value::Array(Vec::new())));
        assert_eq!(end.get("values"), first.get("values"));
        put(&mut page, "after", 1usize.into());
        assert_eq!(request(page)?.get("ids"), Some(&parse(r#"["b","c"]"#)));
        request(view("album_artist"))?;
        assert_eq!(order(), ["artist", "year", "title", "album_artist"]);
        let old = request(absent.clone())?;
        let change = edit(&view("title"), &first, "title", "set", &["Absent"]);
        request(change.clone())?;
        let fresh = request(absent)?;
        assert_ne!(fresh.get("revision"), old.get("revision"));
        assert_eq!(fresh.get("total"), Some(&3usize.into()));
        assert_eq!(
            fresh.get("values"),
            Some(&parse(r#"[{"value":"Absent","count":3}]"#))
        );
        assert_eq!(request(change), Err(CHANGED));
        Ok(())
    }

    #[test]
    fn facet_cache_reuses_pages_and_expires_on_edits_and_eviction() {
        let dir = Temp::new();
        let org = index();
        let req = view("title");
        let preview = org.request(&dir.0, &req).unwrap();
        let mut second = req.clone();
        put(&mut second, "after", 1usize.into());
        for field in ["album_artist", "artist", "year", "genre", "sample_rate"] {
            org.request(&dir.0, &view(field)).unwrap();
            let page = org.request(&dir.0, &second).unwrap();
            assert_eq!(page.get("values"), preview.get("values"));
            assert_ne!(page.get("ids"), preview.get("ids"));
            let cache = org.buckets.lock().unwrap();
            assert!(cache.len() <= 4);
            assert_eq!(cache.last().unwrap().field, "title");
        }
        let mut filtered = with_filter("artist", "is", "Ada");
        put(&mut filtered, "field", "title".into());
        let slice = org.request(&dir.0, &filtered).unwrap();
        assert_ne!(slice.get("values"), preview.get("values"));
        let command = edit(&req, &preview, "title", "set", &["Changed"]);
        let edited = org.request(&dir.0, &command).unwrap();
        assert_eq!(
            edited.get("values"),
            Some(&parse(r#"[{"value":"Changed","count":3}]"#))
        );
        assert_eq!(
            edited.get("values"),
            org.request(&dir.0, &req).unwrap().get("values")
        );
        assert!(org.request(&dir.0, &command).is_err());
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
        assert_eq!(after.get("changed_count"), Some(&2usize.into()));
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
    fn incomplete_sources_preserve_detail_and_block_only_unsafe_edits() {
        let dir = Temp::new();
        let all = view("genre");
        let first = index();
        let preview = first.request(&dir.0, &all).unwrap();
        first
            .request(&dir.0, &edit(&all, &preview, "mood", "set", &["ok"]))
            .unwrap();
        drop(first);

        let mut org = Organizer::new();
        let big = "x".repeat(MAX_VALUE_BYTES + 1);
        let many = object([(
            "GENRE",
            Value::Array((0..65).map(|i| format!("g{i}").into()).collect()),
        )]);
        let mixed = object([
            ("Genre", Value::Array(vec!["kept".into()])),
            ("genre", Value::Array(vec![big.clone().into()])),
        ]);
        let only = object([("GENRE", Value::Array(vec![big.into()]))]);
        let normal = object([("genre", Value::Array(vec!["kept".into(); 65]))]);
        for (id, raw) in [("a", &many), ("b", &mixed), ("c", &only), ("d", &normal)] {
            org.add(id, &object([("title", id.into())]), raw).unwrap();
        }
        assert_eq!(org.fields["genre"].row(0).count(), 64);
        assert_eq!(org.fields["genre"].incomplete, [0, 1, 2]);
        let before = fs::read(dir.0.join(OVERLAY)).unwrap();
        for (id, raw) in [("a", &many), ("b", &mixed), ("c", &only)] {
            let mut expected = raw.clone();
            put(&mut expected, "mood", parse(r#"["ok"]"#));
            assert_eq!(org.tags(&dir.0, id, raw).unwrap(), expected);
            let req = with_filter("title", "is", id);
            let preview = org.request(&dir.0, &req).unwrap();
            for mode in ["add", "remove"] {
                assert_eq!(
                    org.request(&dir.0, &edit(&req, &preview, "GENRE", mode, &["kept"])),
                    Err("range")
                );
            }
        }
        let preview = org.request(&dir.0, &all).unwrap();
        assert_eq!(
            org.request(&dir.0, &edit(&all, &preview, "genre", "add", &["new"])),
            Err("range")
        );
        assert_eq!(fs::read(dir.0.join(OVERLAY)).unwrap(), before);
        let clean = with_filter("title", "is", "d");
        let preview = org.request(&dir.0, &clean).unwrap();
        org.request(&dir.0, &edit(&clean, &preview, "genre", "add", &["new"]))
            .unwrap();
        assert_eq!(
            org.tags(&dir.0, "d", &normal).unwrap().get("genre"),
            Some(&parse(r#"["kept","new"]"#))
        );

        // Replace with the exact visible prefix. This intentionally hides
        // the oversized source value. Reset must expose both aliases again.
        let req = with_filter("title", "is", "b");
        let preview = org.request(&dir.0, &req).unwrap();
        let replaced = org
            .request(&dir.0, &edit(&req, &preview, "genre", "set", &["kept"]))
            .unwrap();
        assert_eq!(replaced.get("changed_count"), Some(&1usize.into()));
        let merged = org.tags(&dir.0, "b", &mixed).unwrap();
        assert_eq!(merged.get("genre"), Some(&parse(r#"["kept"]"#)));
        assert!(merged.get("Genre").is_none());
        assert_eq!(
            org.request(&dir.0, &edit(&req, &replaced, "genre", "remove", &["kept"])),
            Err("range")
        );
        let reset = org
            .request(&dir.0, &edit(&req, &replaced, "genre", "reset", &[]))
            .unwrap();
        assert_eq!(reset.get("changed_count"), Some(&1usize.into()));
        let restored = org.tags(&dir.0, "b", &mixed).unwrap();
        assert_eq!(restored.get("genre"), mixed.get("genre"));
        assert_eq!(restored.get("Genre"), mixed.get("Genre"));
    }

    #[test]
    fn edit_counts_only_changed_tracks_and_preserves_no_op_revisions() {
        let dir = Temp::new();
        let org = index();
        let mut req = view("my_group");
        put(&mut req, "limit", 1usize.into());
        let mut preview = org.request(&dir.0, &req).unwrap();
        assert!(preview.get("changed_count").is_none());
        for (mode, values, count) in [
            ("remove", &["absent"][..], 0usize),
            ("reset", &[], 0),
            ("add", &["One", "ONE"], 2),
            ("add", &["one"], 0),
            ("remove", &["Two"], 1),
            ("remove", &["Two"], 0),
            ("reset", &[], 2),
            ("set", &["One"], 2),
            ("set", &["One"], 0),
            ("reset", &[], 2),
            ("reset", &[], 0),
        ] {
            let after = org
                .request(&dir.0, &edit(&req, &preview, "My Group", mode, values))
                .unwrap();
            assert_eq!(after.get("changed_count"), Some(&count.into()), "{mode}");
            assert_eq!(after.get("total"), Some(&3usize.into()));
            assert_eq!(preview.get("revision") == after.get("revision"), count == 0);
            preview = after;
        }
    }

    #[test]
    fn bulk_add_budgets_unique_vectors_before_copying_or_publishing() {
        let dir = Temp::new();
        let mut org = Organizer::new();
        for i in 0..20_000 {
            let id = format!("r{i}");
            org.add(&id, &object([("title", id.clone().into())]), &Value::Null)
                .unwrap();
        }
        let req = view("genre");
        let preview = org.request(&dir.0, &req).unwrap();
        let long = ["a", "b", "c"].map(|s| s.repeat(MAX_VALUE_BYTES));
        let values = long.each_ref().map(String::as_str);
        // One distinct group over 20k rows fits. Combining the same values
        // with 20k distinct titles exceeds the aggregate construction budget
        // even though the encoded file alone would fit in 64 MiB.
        let saved = org
            .request(&dir.0, &edit(&req, &preview, "genre", "add", &values))
            .unwrap();
        assert_eq!(saved.get("changed_count"), Some(&20_000usize.into()));
        assert_eq!(org.load(&dir.0).unwrap().fields["genre"].groups.len(), 1);
        let before = fs::read(dir.0.join(OVERLAY)).unwrap();
        assert_eq!(
            org.request(&dir.0, &edit(&req, &saved, "title", "add", &values)),
            Err("range")
        );
        assert_eq!(fs::read(dir.0.join(OVERLAY)).unwrap(), before);
        assert_eq!(
            org.request(&dir.0, &req).unwrap().get("revision"),
            saved.get("revision")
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
    fn only_full_snapshot_membership_can_reuse_a_revision() {
        let org = Organizer::for_snapshot("index", "stamp");
        let mut rows = vec![true; 4096];
        let digest = |org: &Organizer, prefix: &[u8], rows: &[bool], plain| {
            let mut expected = prefix.to_vec();
            let mut total = 0;
            for (index, _) in rows.iter().enumerate().filter(|(_, keep)| **keep) {
                expected.extend_from_slice(&(index as u32).to_le_bytes());
                total += 1;
            }
            let result = org.selection_revision(prefix.to_vec(), rows, plain);
            assert_eq!(result, (total, sha256(&expected)));
            result.1
        };
        let standalone = Organizer::new();
        digest(&standalone, b"a", &rows, true);
        assert!(standalone.whole.lock().unwrap().is_none());
        digest(&org, b"a", &rows[..4095], true);
        digest(&org, b"a", &rows, false);
        assert!(org.whole.lock().unwrap().is_none());
        let first = digest(&org, b"a", &rows, true);
        assert_eq!(org.whole.lock().unwrap().as_ref().unwrap().digest, first);
        assert_eq!(digest(&org, b"a", &rows, true), first);
        rows[4095] = false;
        assert_ne!(digest(&org, b"a", &rows, true), first);
        assert_eq!(org.whole.lock().unwrap().as_ref().unwrap().digest, first);
        rows[4095] = true;
        let other = digest(&org, b"b", &rows, true);
        assert_ne!(other, first);
        rows.push(true);
        assert_ne!(digest(&org, b"b", &rows, true), other);
        let pinned = org.whole.lock().unwrap();
        assert_eq!(pinned.as_ref().unwrap().rows, 4097);
        assert_eq!(digest(&org, b"a", &rows[..4096], true), first);
    }

    fn synthetic_index(rows: usize) -> Result<Organizer> {
        let mut org = Organizer::new();
        for i in 0..rows {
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
            org.add(&format!("{i:032x}"), &data, &tags)?;
        }
        Ok(org)
    }

    fn synthetic_samples(b: &Benchmark, org: &Organizer, dir: &Path) -> Result<()> {
        const PAGE: usize = 40;
        // Selection is independent of the facet column. Check every returned
        // ID and the raw row cursor, including for non-contiguous matches.
        let check = |page: &Value, total: usize, skip: usize, first: usize, step: usize| {
            assert_eq!(page.get("total"), Some(&total.into()));
            let ids = page.get("ids").unwrap().as_array().unwrap();
            assert_eq!(ids.len(), PAGE);
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(id, &Value::from(format!("{:032x}", first + i * step)));
            }
            let next = if skip + PAGE == total {
                Value::Null
            } else {
                (first + (PAGE - 1) * step + 1).into()
            };
            assert_eq!(page.get("next"), Some(&next));
        };
        for sample in 1..=SAMPLES {
            let start = page_start(sample, b.rows, PAGE);
            let mut request = view("genre");
            put(&mut request, "limit", PAGE.into());
            put(&mut request, "after", start.into());
            let (genres, _) = b.measure("warm_genre", sample, || org.request(dir, &request))?;
            check(&genres, b.rows, start, start, 1);
            assert_eq!(group(&genres, "group")?, b.rows as u64);

            put(&mut request, "field", "title".into());
            let (titles, _) =
                b.measure("high_cardinality", sample, || org.request(dir, &request))?;
            check(&titles, b.rows, start, start, 1);
            let values = titles.get("values").unwrap().as_array().unwrap();
            assert_eq!(values.len(), TOP);
            for (i, value) in values.iter().enumerate() {
                assert_eq!(text(value, "value")?, format!("item {i:06}"));
                assert_eq!(value.get("count"), Some(&1usize.into()));
            }

            // Each genre hits one row in 50, alternating between two moods.
            let genre = sample * 17 % 50;
            let total = b.rows / 50;
            let skip = page_start(sample, total, PAGE);
            let mut request = with_filter("genre", "is", &format!("g{genre}"));
            put(&mut request, "field", "mood".into());
            put(&mut request, "limit", PAGE.into());
            put(&mut request, "after", (skip * 50).into());
            let (filtered, _) =
                b.measure("filtered_facet", sample, || org.request(dir, &request))?;
            check(&filtered, total, skip, skip * 50 + genre, 50);
            for mood in [genre % 10, genre % 10 + 10] {
                assert_eq!(group(&filtered, &format!("m{mood}"))?, (total / 2) as u64);
            }
            // Four digits isolate one artist in this genre. The terms must
            // match across two fields and narrow the filtered selection.
            let artist = 1000 + sample * 17;
            put(&mut request, "after", 0usize.into());
            put(&mut request, "query", format!("group a{artist}").into());
            let (hits, _) = b.measure("warm_search", sample, || org.request(dir, &request))?;
            check(&hits, b.rows / 2500, 0, artist, 2500);
            put(
                &mut request,
                "query",
                format!("group absent{sample}").into(),
            );
            let (miss, _) = b.measure("miss", sample, || org.request(dir, &request))?;
            assert_eq!(miss.get("total"), Some(&0usize.into()));
            assert_eq!(miss.get("next"), Some(&Value::Null));
            for key in ["ids", "values"] {
                assert!(miss.get(key).unwrap().as_array().unwrap().is_empty());
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "isolated 100k synthetic metadata benchmark"]
    fn synthetic_100k() -> Result<()> {
        let b = Benchmark::new();
        let rows = b.rows;
        let dir = Temp::new();
        let (org, build) = b.measure("build", 1, || synthetic_index(rows))?;
        assert_eq!(org.postings, 11 * rows);
        assert_eq!(org.fields["genre"].labels.len(), 51);
        assert_eq!(std::mem::size_of::<(u32, u32)>(), 8);
        let req = view("genre");
        let (preview, facet) = b.measure("facet", 1, || org.request(&dir.0, &req))?;
        assert_eq!(preview.get("total"), Some(&rows.into()));
        assert_eq!(group(&preview, "group")?, rows as u64);
        assert_eq!(group(&preview, "g1")?, (rows / 50) as u64);
        let mut search = with_filter("genre", "is", "g1");
        put(&mut search, "query", "group item".into());
        let (hits, search_time) = b.measure("search", 1, || org.request(&dir.0, &search))?;
        assert_eq!(hits.get("total"), Some(&(rows / 50).into()));
        let (top, _) = b.measure("distinct_titles", 1, || org.request(&dir.0, &view("title")))?;
        assert_eq!(top.get("values").unwrap().as_array().unwrap().len(), TOP);
        if b.detailed {
            synthetic_samples(&b, &org, &dir.0)?;
        }
        let command = edit(&req, &preview, "batch", "set", &["checked"]);
        let (applied, bulk) = b.measure("bulk", 1, || org.request(&dir.0, &command))?;
        assert_eq!(applied.get("changed_count"), Some(&rows.into()));
        assert_ne!(applied.get("revision"), preview.get("revision"));
        let size = dir.0.join(OVERLAY).metadata().unwrap().len();
        assert!((33 * rows as u64..34 * rows as u64).contains(&size));
        drop(org);
        let mut again = Organizer::new();
        let last = format!("{:032x}", rows - 1);
        again.add(&last, &object([]), &object([]))?;
        let filter = with_filter("batch", "is", "checked");
        let (restored, _) = b.measure("overlay_reload", 1, || again.request(&dir.0, &filter))?;
        assert_eq!(restored.get("total"), Some(&1usize.into()));
        assert_eq!(restored.get("ids"), Some(&Value::Array(vec![last.into()])));
        if b.detailed {
            println!("scale rows={rows} overlay_bytes={size}");
        } else {
            println!("{rows} rows, build {build:?}, facet {facet:?}, search {search_time:?}, bulk {bulk:?}, overlay {size} bytes");
        }
        Ok(())
    }
}
