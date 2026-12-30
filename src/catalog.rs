//! An immutable snapshot. The catalog keeps paths and a compact searchable
//! projection resident; the full tags and artwork are read on demand.
use crate::{
    codec::{base64, digest, sha256},
    extra,
    json::{self, object, Value as V},
    organize::{Cache, Inheritance, Overlay},
    probe, room,
    storage::*,
    Result,
};
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
#[cfg(unix)]
use std::{
    sync::Weak,
    time::{Duration, Instant},
};
pub mod display;
const MAX_ART: usize = 8 << 20;
const PREVIEW_CONVERSION: &str = "sRGB-1";
const MAX_ROW: usize = 4 << 20;
const MAGIC: &[u8] = b"MPXIDX02";
const CATALOG: &str = "library.mpx";
const BAD: &str = "invalid";
pub fn string<'a>(v: &'a V, k: &str) -> Result<&'a str> {
    v.get(k).and_then(V::as_str).ok_or(BAD)
}
fn number(v: &V, k: &str, d: Option<u64>) -> Result<u64> {
    match v.get(k) {
        Some(x) => x.as_u64(),
        None => d,
    }
    .ok_or(BAD)
}
fn hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn parse(data: &[u8]) -> Result<V> {
    json::parse(std::str::from_utf8(data).map_err(|_| BAD)?)
}
fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "flac" => "audio/flac",
        "wav" | "wave" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" | "alac" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "aif" | "aiff" => "audio/aiff",
        "wv" => "audio/wavpack",
        "ape" => "audio/ape",
        "wma" => "audio/x-ms-wma",
        "aac" => "audio/aac",
        _ => return None,
    })
}
fn image(bytes: &[u8]) -> Result<&'static str> {
    if bytes.len() > MAX_ART {
        return Err(BAD);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Ok("image/jpeg")
    } else {
        Err(BAD)
    }
}
fn stored_art(dir: &Path, id: &str, size: Option<u64>) -> Result<bool> {
    if !hex(id, 64) {
        return Err(BAD);
    }
    match private_file(&dir.join("art").join(id)) {
        Ok(mut f) => {
            let len = f.metadata().map_err(|_| IO)?.len();
            if len > MAX_ART as u64
                || size.is_some_and(|n| n != len)
                || digest(&mut f).map_err(|_| IO)? != id
            {
                return Err(CHANGED);
            }
            Ok(true)
        }
        Err("missing") => Ok(false),
        Err(e) => Err(e),
    }
}
fn art(dir: &Path, bytes: &[u8]) -> Result<String> {
    image(bytes)?;
    let id = sha256(bytes);
    if !stored_art(dir, &id, Some(bytes.len() as u64))? {
        store(&dir.join("art").join(&id), bytes)?;
    }
    Ok(id)
}
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    fold_chars(s.chars(), &mut out);
    out
}
fn fold_chars(chars: impl Iterator<Item = char>, out: &mut String) {
    for c in chars.flat_map(char::to_lowercase) {
        let c = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'î' | 'í' | 'ï' | 'ì' | 'ī' => 'i',
            'ñ' | 'ń' => 'n',
            'ö' | 'ô' | 'ó' | 'ò' | 'õ' | 'ō' | 'ø' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'ū' => 'u',
            'š' | 'ś' => 's',
            'ż' | 'ž' | 'ź' => 'z',
            'ý' | 'ÿ' => 'y',
            '\u{300}'..='\u{36f}' => continue,
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        out.push(c)
    }
}
fn label(t: &BTreeMap<String, Vec<String>>, keys: &[&str], fallback: &str) -> String {
    keys.iter()
        .filter_map(|k| t.get(*k))
        .flatten()
        .map(|x| x.trim())
        .find(|v| !v.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(1024)
        .collect()
}
fn ordinal(s: String) -> u32 {
    s.chars()
        .take(8)
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or(0)
}
// Match the original grouping key (ASCII-escaped JSON with comma-space delimiters).
fn release(fields: [&str; 5]) -> String {
    let parts = fields
        .iter()
        .map(|f| {
            let mut s = String::new();
            for c in V::from(*f).stringify().chars() {
                if c as u32 >= 127 {
                    for w in c.encode_utf16(&mut [0; 2]) {
                        s.push_str(&format!("\\u{w:04x}"))
                    }
                } else {
                    s.push(c)
                }
            }
            s
        })
        .collect::<Vec<_>>()
        .join(", ");
    sha256(format!("[{parts}]").as_bytes())[..32].into()
}
fn make_row(
    root: &Path,
    rel: &str,
    sig: &str,
    folder: &str,
    cover: Option<String>,
    n: usize,
    info: probe::Metadata,
    key: Key,
    bytes: u64,
) -> Result<V> {
    let path = Path::new(rel);
    let parent = path.parent().ok_or(BAD)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or(BAD)?
        .to_ascii_lowercase();
    let get = |names: &[&str]| label(&info.tags, names, "");
    let artist = label(
        &info.tags,
        &["artist", "performer", "album_artist", "albumartist"],
        "Unknown artist",
    );
    let aa = label(
        &info.tags,
        &["albumartist", "album_artist", "album artist"],
        &artist,
    );
    let album = label(
        &info.tags,
        &["album"],
        parent
            .file_name()
            .or_else(|| root.file_name())
            .and_then(|x| x.to_str())
            .unwrap_or("Singles"),
    );
    let title = label(
        &info.tags,
        &["title"],
        path.file_stem().and_then(|x| x.to_str()).ok_or(BAD)?,
    );
    let edition = get(&[
        "edition",
        "version",
        "catalognumber",
        "catalog_number",
        "catalog number",
        "media",
    ]);
    let year: String = get(&["date", "year", "originaldate"])
        .chars()
        .take(4)
        .collect();
    let release = release([
        if parent.as_os_str().is_empty() {
            "."
        } else {
            parent.to_str().ok_or(BAD)?
        },
        &album,
        &aa,
        &edition,
        &get(&["musicbrainz_albumid", "musicbrainz album id"]),
    ]);
    let words = fold(
        &[
            &title,
            &artist,
            &aa,
            &album,
            &year,
            &edition,
            &get(&["genre"]),
            &get(&["composer"]),
        ]
        .map(|v| v.as_str())
        .join(" "),
    );
    let version = sha256(format!("{}{}", key.id, sig).as_bytes());
    let data = object([
        ("seq", n.into()),
        ("id", key.id.into()),
        ("sha256", key.hash.into()),
        ("size", bytes.into()),
        ("mime", mime(&ext).ok_or(BAD)?.into()),
        ("title", title.into()),
        ("artist", artist.into()),
        ("album", album.into()),
        ("album_artist", aa.into()),
        ("year", year.into()),
        ("edition", edition.into()),
        ("release", release.into()),
        ("disc_no", ordinal(get(&["discnumber", "disc"])).into()),
        ("track_no", ordinal(get(&["tracknumber", "track"])).into()),
        ("version", version.into()),
        ("cover", cover.map(V::from).unwrap_or(V::Null)),
        ("audio", info.audio),
    ]);
    let tags = V::Object(
        info.tags
            .into_iter()
            .map(|(k, l)| (k, V::Array(l.into_iter().map(V::from).collect())))
            .collect(),
    );
    Ok(object([
        // Private provenance only. Explicitly rescan earlier covered rows once, even
        // with an unchanged sidecar. Equal hashes do not prove origin.
        ("embedded", info.art.is_some().into()),
        ("path", rel.into()),
        ("sig", sig.into()),
        ("folder", folder.into()),
        ("data", data),
        ("words", words.into()),
        ("tags", tags),
    ]))
}
fn frame(out: &mut impl Write, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_ROW {
        return Err(BAD);
    }
    out.write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| out.write_all(sha256(bytes).as_bytes()))
        .and_then(|_| out.write_all(bytes))
        .map_err(|_| IO)
}
struct Frame {
    marker: [u8; 68],
    bytes: Vec<u8>,
}
fn read_frame(f: &mut impl Read, hash: Option<&mut crate::codec::Sha256>) -> Result<Frame> {
    let mut marker = [0; 68];
    f.read_exact(&mut marker).map_err(|_| IO)?;
    let size = u32::from_le_bytes(marker[..4].try_into().map_err(|_| IO)?) as usize;
    if size == 0 || size > MAX_ROW {
        return Err(IO);
    }
    let mut b = vec![0; size];
    f.read_exact(&mut b).map_err(|_| IO)?;
    if sha256(&b).as_bytes() != &marker[4..] {
        return Err(CHANGED);
    }
    if let Some(hash) = hash {
        hash.update(&marker);
    }
    Ok(Frame { marker, bytes: b })
}
struct Cursor<'a>(&'a File, u64);
impl Read for Cursor<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read_at(b, self.1)?;
        self.1 += n as u64;
        Ok(n)
    }
}
fn frame_at(file: &File, offset: u64) -> Result<Frame> {
    read_frame(&mut Cursor(file, offset), None)
}
// Share repeated labels and search terms within one snapshot. Retain no
// dictionary of unused names after the load has completed.
#[derive(Default)]
struct Vocabulary {
    labels: HashSet<Arc<str>>,
    terms: HashMap<Arc<str>, u32>,
    words: Vec<Arc<str>>,
}
impl Vocabulary {
    fn label(&mut self, text: &str) -> Arc<str> {
        if let Some(hit) = self.labels.get(text) {
            return hit.clone();
        }
        let value: Arc<str> = text.into();
        self.labels.insert(value.clone());
        value
    }
    fn tokenize(&mut self, data: &V, tags: &V) -> Result<Box<[u32]>> {
        let mut tokens = Vec::new();
        let mut folded = String::new();
        // Keep the field in the low bits of each posting. A replacement
        // shadows only that field, even when two fields share the same word.
        for (field, name) in SEARCH.iter().enumerate() {
            let value = if matches!(*name, "genre" | "composer") {
                tags.get(name)
                    .and_then(V::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(V::as_str)
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .unwrap_or("")
            } else {
                string(data, name)?
            };
            folded.clear();
            fold_chars(value.chars().take(1024), &mut folded);
            for word in folded.split_whitespace() {
                let idx = match self.terms.get(word) {
                    Some(i) => *i,
                    None => {
                        let idx = u32::try_from(self.words.len()).map_err(|_| BAD)?;
                        let label: Arc<str> = word.into();
                        self.words.push(label.clone());
                        self.terms.insert(label, idx);
                        idx
                    }
                };
                tokens.push(idx.checked_mul(SEARCH.len() as u32).ok_or(BAD)? + field as u32);
            }
        }
        tokens.sort_unstable();
        tokens.dedup();
        Ok(tokens.into_boxed_slice())
    }
}
const SEARCH: [&str; 8] = [
    "title",
    "artist",
    "album_artist",
    "album",
    "year",
    "edition",
    "genre",
    "composer",
];

struct Row {
    seq: usize,
    offset: u64,
    id: Arc<str>,
    rel: Box<Path>,
    sig: Box<str>,
    words: Box<[u32]>,
    artist: Arc<str>,
    album_artist: Arc<str>,
    release: Arc<str>,
    inheritance: Inheritance,
}
// Never derive identity, ordering or transport fields from editable text.
impl Row {
    fn edits<'a>(&self, overlay: &'a Overlay, pos: usize, name: &str) -> Option<&'a [Arc<str>]> {
        overlay
            .values(pos, name)
            .or_else(|| self.inheritance.values(overlay, pos, name))
    }

    fn summary(&self, overlay: &Overlay, pos: usize, data: &mut V) {
        if overlay.is_empty() {
            return;
        }
        let V::Object(fields) = data else { return };
        let mut credits = Vec::new();
        let mut budget = 4096;
        for name in &SEARCH[..6] {
            if let Some(values) = self.edits(overlay, pos, name) {
                let label = values.first().map_or("", AsRef::as_ref);
                let value = if *name == "year" && overlay.values(pos, "year").is_none() {
                    V::from(label.chars().take(4).collect::<String>())
                } else {
                    V::from(label)
                };
                fields.insert((*name).into(), value);
                if matches!(*name, "artist" | "album_artist") {
                    for other in values.iter().skip(1) {
                        if other.len() <= budget && !credits.contains(other) {
                            budget -= other.len();
                            credits.push(other.clone());
                        }
                    }
                }
            }
        }
        if !credits.is_empty() {
            fields.insert(
                "artist_names".into(),
                V::Array(credits.iter().map(|c| V::from(c.as_ref())).collect()),
            );
        }
    }

    fn by_artist(&self, overlay: &Overlay, pos: usize, target: &str) -> bool {
        [
            ("artist", &self.artist),
            ("album_artist", &self.album_artist),
        ]
        .into_iter()
        .any(|(field, base)| match self.edits(overlay, pos, field) {
            Some(values) => values.iter().any(|v| v.to_lowercase() == target),
            None => base.as_ref() == target,
        })
    }
}

// Each entry spans every row containing this folded term, across all fields.
// Spans can contain false positives. The existing matcher remains authoritative.
// Bound the accelerator independently of the number of rows and keep the scan
// available for extreme vocabularies and for edits that introduce new terms.
struct Span {
    term: u32,
    first: u32,
    end: u32,
}

fn spans(rows: &[Row], vocabulary: &[Arc<str>]) -> Vec<Span> {
    if rows.len() > u32::MAX as usize || vocabulary.len() > 2_000_000 {
        return Vec::new();
    }
    let mut ranges: Vec<_> = (0..vocabulary.len() as u32)
        .map(|term| Span {
            term,
            first: u32::MAX,
            end: 0,
        })
        .collect();
    for (pos, r) in rows.iter().enumerate() {
        for token in &r.words {
            let s = &mut ranges[*token as usize / SEARCH.len()];
            s.first = s.first.min(pos as u32);
            s.end = pos as u32 + 1;
        }
    }
    ranges.sort_unstable_by(|a, b| vocabulary[a.term as usize].cmp(&vocabulary[b.term as usize]));
    ranges
}

fn search_window(
    ranges: &[Span],
    vocab: &[Arc<str>],
    terms: &[&str],
    mut start: usize,
    mut end: usize,
) -> std::ops::Range<usize> {
    if !ranges.is_empty() {
        for &term in terms {
            let i = ranges.partition_point(|s| vocab[s.term as usize].as_ref() < term);
            let rest = &ranges[i..];
            let n = rest.partition_point(|s| vocab[s.term as usize].starts_with(term));
            if n == 0 {
                return 0..0;
            }
            if n > 4096 {
                continue;
            }
            let mut first = u32::MAX;
            let mut last = 0;
            for s in &rest[..n] {
                first = first.min(s.first);
                last = last.max(s.end);
            }
            start = start.max(first as usize);
            end = end.min(last as usize);
        }
    }
    start.min(end)..end
}

pub(crate) struct Index {
    // This snapshot is the entire host-approved view. Sidecars and
    // subsequent publications belong to a different authorization.
    published: bool,
    collection: Option<String>,
    ranges: Vec<Span>,
    edits: Arc<Mutex<Cache>>,
    facets: std::sync::OnceLock<Result<crate::organize::Organizer>>,
    rows: Vec<Row>,
    vocabulary: Vec<Arc<str>>,
    #[cfg(unix)]
    file: File,
    #[cfg(windows)]
    file: CatalogFile,
    stamp: String,
    generation: String,
    root: PathBuf,
    identity: String,
    ids: HashMap<Arc<str>, usize>,
    covers: HashSet<String>,
}

// Both consumers validate the complete framed snapshot. The scanner needs
// path and signature lookups, but no resident search terms or facet labels.
struct Snapshot {
    file: File,
    stamp: String,
    generation: String,
    root: PathBuf,
    identity: String,
    ids: HashMap<Arc<str>, usize>,
    covers: HashSet<String>,
    absent: HashMap<String, (String, usize)>,
}
// A miss here must never prevent playback or make a catalog unreadable.
// Only hashes in the live snapshot can be resolved. The offline producer
// binds each JPEG to its tier and original digest under a private directory.
fn derivative(dir: &Path, hash: &str, tier: &str) -> Result<Vec<u8>> {
    let limit = match tier {
        "tiny" => 8192,
        "grid" => 196608,
        _ => return Err(BAD),
    };
    if !hex(hash, 64) {
        return Err(BAD);
    }
    let path = dir.join("sleeves-v1").join(format!("{hash}.{tier}"));
    let mut blob = small(&mut private_file(&path)?, 64 + limit)?;
    if blob.len() < 67 || !blob[64..].starts_with(b"\xff\xd8\xff") {
        return Err(BAD);
    }
    let data = blob.split_off(64);
    // Match the color-managed envelope from tools/preview.py. Earlier
    // checksums can bind the correct cover to unconverted RGB values.
    let mut bound = format!("MPX-{PREVIEW_CONVERSION}\0{hash}{tier}").into_bytes();
    bound.extend_from_slice(&data);
    if sha256(&bound).as_bytes() != blob {
        return Err(CHANGED);
    }
    Ok(data)
}

impl Index {
    // Return at most the first window, even for a library of millions.
    // Project just one row per release, and stop early on unusually large
    // compilations. No cached label is ever a playable track.
    fn shelf(&self, dir: &Path, edits: &Overlay) -> Result<V> {
        let mut cards = Vec::new();
        let mut seen = HashSet::new();
        let mut pictures = BTreeMap::new();
        let mut budget = 768 * 1024;
        let mut captions = 256 * 1024;
        let mut remaining = 4usize << 20;
        for (pos, row) in self.rows.iter().take(8192).enumerate() {
            if !seen.insert(row.release.as_ref()) {
                continue;
            }
            let mut size = [0u8; 4];
            self.reader()?
                .read_exact_at(&mut size, row.offset)
                .map_err(|_| IO)?;
            let length = u32::from_le_bytes(size) as usize;
            if length > remaining {
                break;
            }
            remaining -= length;
            let V::Object(mut entry) = self.raw(row)? else {
                return Err(IO);
            };
            let mut data = entry.remove("data").ok_or(IO)?;
            row.summary(edits, pos, &mut data);
            let mut card = BTreeMap::new();
            for field in [
                "release",
                "cover",
                "album",
                "album_artist",
                "year",
                "edition",
            ] {
                let value = data.get(field).ok_or(IO)?;
                let size = value.as_str().map_or(0, str::len);
                if size > 1024 || size > captions {
                    return Ok(V::Null);
                }
                captions -= size;
                card.insert(field.to_owned(), value.clone());
            }
            if let Ok(hash) = string(&data, "cover") {
                if budget >= 8192 && self.covers.contains(hash) && !pictures.contains_key(hash) {
                    if let Ok(bytes) = derivative(dir, hash, "tiny") {
                        budget -= bytes.len();
                        pictures.insert(hash.to_owned(), base64(&bytes).into());
                    }
                }
            }
            cards.push(V::Object(card));
            if cards.len() == 240 {
                break;
            }
        }
        Ok(object([
            ("cards", V::Array(cards)),
            ("conversion", PREVIEW_CONVERSION.into()),
            ("pictures", V::Object(pictures)),
        ]))
    }
    fn previews(&self, dir: &Path, req: &V) -> Result<V> {
        let hashes = req.get("hashes").and_then(V::as_array).ok_or(BAD)?;
        if hashes.is_empty() || hashes.len() > 24 {
            return Err(BAD);
        }
        let mut result = BTreeMap::new();
        let mut used = 0;
        let mut count = 0;
        for key in hashes {
            let hash = key.as_str().ok_or(BAD)?;
            if !hex(hash, 64) {
                return Err(BAD);
            }
            if self.covers.contains(hash) && !result.contains_key(hash) {
                if let Ok(bytes) = derivative(dir, hash, "grid") {
                    used += bytes.len();
                    if used > 512 * 1024 {
                        break;
                    }
                    result.insert(hash.to_owned(), base64(&bytes).into());
                }
            }
            count += 1;
        }
        Ok(object([
            ("count", V::from(count as usize)),
            ("conversion", PREVIEW_CONVERSION.into()),
            ("pictures", V::Object(result)),
        ]))
    }
}

impl Snapshot {
    fn read(
        dir: &Path,
        name: &str,
        expected: Option<&str>,
        mut visit: impl FnMut(u64, usize, Arc<str>, &V, &V) -> Result<()>,
    ) -> Result<Self> {
        let file = private_file(&dir.join(name))?;
        let m = file.metadata().map_err(|_| IO)?;
        #[cfg(unix)]
        let initial = signature(&m);
        #[cfg(windows)]
        let initial = file_stamp(&file)?;
        if let Some(pin) = expected {
            // Use positional reads on this descriptor. Never reopen the
            // path between authenticating the bytes and parsing them.
            if !hex(pin, 64)
                || digest(&mut Cursor(&file, 0)).map_err(|_| IO)? != pin
                || stamp(&file)? != initial
            {
                return Err(CHANGED);
            }
        }
        let mut f = BufReader::with_capacity(128 * 1024, &file);
        let mut magic = [0; 8];
        f.read_exact(&mut magic).map_err(|_| IO)?;
        if magic != MAGIC && magic != *b"MPXIDX01" {
            return Err(IO);
        }
        let mut generation = crate::codec::Sha256::new();
        let header = parse(&read_frame(&mut f, Some(&mut generation))?.bytes)?;
        let root = PathBuf::from(string(&header, "root")?);
        let mut covers = HashSet::new();
        let mut count = [0; 8];
        f.read_exact(&mut count).map_err(|_| IO)?;
        let n = u64::from_le_bytes(count);
        // Never preallocate an unbounded amount from an unchecked count.
        let capacity = n.min(m.len() / 69).min(131072) as usize;
        let mut ids = HashMap::with_capacity(capacity);
        let mut sequences = HashSet::with_capacity(capacity);
        let mut offset = f.stream_position().map_err(|_| IO)?;
        for _ in 0..n {
            let row = read_frame(&mut f, Some(&mut generation))?;
            let item = parse(&row.bytes)?;
            let data = item.get("data").ok_or(IO)?;
            let id: Arc<str> = string(data, "id")?.into();
            let seq = usize::try_from(number(data, "seq", None)?).map_err(|_| BAD)?;
            if !hex(&id, 32)
                || ids.insert(id.clone(), ids.len()).is_some()
                || seq == 0
                || seq > 9007199254740991
                || !sequences.insert(seq)
            {
                return Err(BAD);
            }
            if let Some(V::Str(h)) = data.get("cover") {
                if !hex(h, 64) {
                    return Err(BAD);
                }
                if !covers.contains(h) {
                    covers.insert(h.clone());
                }
            }
            visit(offset, seq, id, &item, data)?;
            offset += (row.marker.len() + row.bytes.len()) as u64;
        }
        let mut absent = HashMap::new();
        if magic == MAGIC {
            f.read_exact(&mut count).map_err(|_| IO)?;
            for _ in 0..u64::from_le_bytes(count) {
                let tombstone = parse(&read_frame(&mut f, Some(&mut generation))?.bytes)?;
                let key = string(&tombstone, "path")?;
                let id = string(&tombstone, "id")?;
                let seq = number(&tombstone, "seq", None)? as usize;
                if !hex(key, 64)
                    || !hex(id, 32)
                    || ids.contains_key(id)
                    || seq == 0
                    || seq > 9007199254740991
                    || !sequences.insert(seq)
                    || absent
                        .insert(key.to_owned(), (id.to_owned(), seq))
                        .is_some()
                {
                    return Err(BAD);
                }
            }
        }
        if f.stream_position().map_err(|_| IO)? != m.len() || stamp(&file)? != initial {
            return Err(IO);
        }
        Ok(Self {
            file,
            stamp: initial,
            generation: generation.finish(),
            identity: string(&header, "identity")?.into(),
            root,
            ids,
            covers,
            absent,
        })
    }
}

impl Index {
    #[cfg(unix)]
    fn reader(&self) -> Result<&File> {
        Ok(&self.file)
    }
    #[cfg(windows)]
    fn reader(&self) -> Result<File> {
        self.file.reader(&self.stamp)
    }
    fn read(dir: &Path, expected: Option<&str>) -> Result<Self> {
        Self::load(dir, CATALOG, expected, || {})
    }
    fn load(
        dir: &Path,
        name: &str,
        expected: Option<&str>,
        mut pause: impl FnMut(),
    ) -> Result<Self> {
        let mut rows = Vec::new();
        let mut vocab = Vocabulary::default();
        let mut snapshot = Snapshot::read(dir, name, expected, |offset, seq, id, item, data| {
            pause();
            // Never consult a writable digest cache or prepare a missing
            // hash in a publisher-owned view.
            if expected.is_some() && !hex(string(data, "sha256")?, 64) {
                return Err(BAD);
            }
            string(item, "folder")?;
            let artist = string(data, "artist")?;
            let album_artist = string(data, "album_artist")?;
            let artist_key = vocab.label(&artist.to_lowercase());
            let album_key = if artist == album_artist {
                artist_key.clone()
            } else {
                vocab.label(&album_artist.to_lowercase())
            };
            string(item, "words")?;
            let tags = item.get("tags").ok_or(IO)?;
            rows.push(Row {
                offset,
                seq,
                id,
                rel: Path::new(string(item, "path")?).into(),
                sig: string(item, "sig")?.into(),
                words: vocab.tokenize(data, tags)?,
                inheritance: Inheritance::new(tags),
                artist: artist_key,
                album_artist: album_key,
                release: vocab.label(string(data, "release")?),
            });
            Ok(())
        })?;
        if !rows.is_sorted_by_key(|r| r.seq) {
            rows.sort_unstable_by_key(|r| r.seq);
            for (index, r) in rows.iter().enumerate() {
                *snapshot.ids.get_mut(&r.id).ok_or(BAD)? = index;
            }
        }
        drop(vocab.labels);
        drop(vocab.terms);
        Ok(Self {
            published: expected.is_some(),
            collection: if expected.is_none() {
                crate::runtime::collection_label(dir, &snapshot.stamp, &snapshot.identity).ok()
            } else {
                None
            },
            ranges: spans(&rows, &vocab.words),
            edits: Arc::default(),
            facets: std::sync::OnceLock::new(),
            #[cfg(unix)]
            file: snapshot.file,
            #[cfg(windows)]
            file: if expected.is_some() {
                CatalogFile::Published(snapshot.file)
            } else {
                CatalogFile::Live(dir.join("library.mpx"))
            },
            stamp: snapshot.stamp,
            generation: snapshot.generation,
            root: snapshot.root,
            identity: snapshot.identity,
            ids: snapshot.ids,
            covers: snapshot.covers,
            rows,
            vocabulary: vocab.words,
        })
    }
    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    fn facet_frames<'a>(
        &'a self,
        file: &'a File,
        from: usize,
    ) -> impl Iterator<Item = Result<Frame>> + 'a {
        // Reuse one private read-ahead buffer for adjacent frames. Sequence
        // order can differ from physical order after a move or a rescan.
        let mut stream = BufReader::with_capacity(128 * 1024, Cursor(file, 0));
        let mut next = 0;
        self.rows[from..].iter().map(move |row| {
            if next == 0 {
                stream.get_mut().1 = row.offset;
            } else if row.offset != next {
                return frame_at(file, row.offset);
            }
            let frame = read_frame(&mut stream, None)?;
            next = row.offset + (frame.marker.len() + frame.bytes.len()) as u64;
            Ok(frame)
        })
    }

    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    fn send_facet_batches(&self, tx: std::sync::mpsc::SyncSender<Vec<Result<V>>>) -> Result<()> {
        // The rendezvous channel queues nothing. Bound each side by both
        // serialized bytes and row count. Decoded JSON can occupy more.
        const LIMIT: usize = 64 * 1024;
        let mut batch = Vec::new();
        let mut bytes = 0;
        let file = self.reader()?;
        for frame in self.facet_frames(&file, 0) {
            let size = frame.as_ref().map_or(0, |f| f.bytes.len());
            if size > LIMIT {
                // Leave this and all later frames for the serial path.
                break;
            }
            if bytes + size > LIMIT || batch.len() == 64 {
                tx.send(std::mem::take(&mut batch)).map_err(|_| IO)?;
                bytes = 0;
            }
            bytes += size;
            // Keep failures in order. A preceding row may fail its own
            // metadata or dictionary checks before this error is reached.
            let item = frame.and_then(|f| parse(&f.bytes));
            let failed = item.is_err();
            batch.push(item);
            if failed {
                break;
            }
        }
        tx.send(batch).map_err(|_| IO)
    }

    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    fn build_facets(&self) -> Result<crate::organize::Organizer> {
        let mut facets = crate::organize::Organizer::for_snapshot(&self.generation, &self.stamp);
        let mut add = |row: &Row, value: V| {
            facets.add(
                &row.id,
                value.get("data").ok_or(IO)?,
                value.get("tags").ok_or(IO)?,
            )
        };
        let mut consumed = 0;
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            let worker = std::thread::Builder::new()
                .spawn_scoped(scope, move || self.send_facet_batches(tx));
            // If spawning fails, the serial path takes the whole index.
            if let Ok(worker) = worker {
                // Dropping the receiver on error unblocks a pending send.
                for value in rx.into_iter().flatten() {
                    add(&self.rows[consumed], value?)?;
                    consumed += 1;
                }
                worker.join().map_err(|_| IO)??;
            }
            Ok(())
        })?;
        if consumed < self.rows.len() {
            let file = self.reader()?;
            for (row, frame) in self.rows[consumed..]
                .iter()
                .zip(self.facet_frames(&file, consumed))
            {
                add(row, parse(&frame?.bytes)?)?;
            }
        }
        facets.share_cache(&self.edits);
        Ok(facets)
    }

    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    fn overlap_facets(rows: usize, available: impl FnOnce() -> Option<usize>) -> bool {
        // Transferring parsed rows between threads slowed the first filter
        // on Linux ARM64. Enable it only on the measured faster target.
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
            && rows >= 4096
            && available().is_some_and(|n| n >= 3)
    }

    #[inline]
    fn build_serial_facets(&self) -> Result<crate::organize::Organizer> {
        let mut facets = crate::organize::Organizer::for_snapshot(&self.generation, &self.stamp);
        // Reuse a single bounded read-ahead buffer for adjacent frames.
        // Out-of-order seq values are legal. Never use the physical
        // order instead of catalog order or share a seek cursor.
        let file = self.reader()?;
        let mut stream = BufReader::with_capacity(128 * 1024, Cursor(&file, 0));
        let mut next = 0;
        for row in &self.rows {
            let frame = if row.offset == next || next == 0 {
                if next == 0 {
                    stream.get_mut().1 = row.offset;
                }
                let frame = read_frame(&mut stream, None)?;
                next = row.offset + (frame.marker.len() + frame.bytes.len()) as u64;
                frame
            } else {
                frame_at(&file, row.offset)?
            };
            let value = parse(&frame.bytes)?;
            facets.add(
                &row.id,
                value.get("data").ok_or(IO)?,
                value.get("tags").ok_or(IO)?,
            )?;
        }
        facets.share_cache(&self.edits);
        Ok(facets)
    }

    fn organizer(&self) -> Result<&crate::organize::Organizer> {
        self.facets
            .get_or_init(|| {
                #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                if Self::overlap_facets(self.rows.len(), || {
                    std::thread::available_parallelism().ok().map(|n| n.get())
                }) {
                    return self.build_facets();
                }
                self.build_serial_facets()
            })
            .as_ref()
            .map_err(|e| *e)
    }

    fn media(&self) -> Result<Root> {
        Root::bind(&self.root, Some(&self.identity))
    }
    fn entry(&self, id: &str) -> Result<&Row> {
        self.ids.get(id).map(|i| &self.rows[*i]).ok_or("missing")
    }
    fn raw(&self, row: &Row) -> Result<V> {
        let file = self.reader()?;
        parse(&frame_at(&file, row.offset)?.bytes)
    }
    fn overlay(&self, dir: &Path) -> Result<Arc<Overlay>> {
        if self.published {
            return Ok(Arc::default());
        }
        Overlay::load(&self.edits, dir, |id| {
            u32::try_from(*self.ids.get(id)?).ok()
        })
    }

    fn track_lyrics(&self, r: &Row, entry: &V, prefer_timed: bool) -> Result<V> {
        extra::lyrics(entry.get("tags").ok_or(IO)?, prefer_timed, || {
            let media = self.media()?;
            media.snapshot(r.rel.as_ref(), &r.sig, |_| {
                let mut previous = None;
                extra::sidecar(|ext| {
                    let p = r.rel.with_extension(ext);
                    let f = match media.access(&p) {
                        Ok(f) => f,
                        Err("missing") => return Ok(None),
                        Err(e) => return Err(e),
                    };
                    // Case-folding volumes can resolve both suffixes to one file.
                    let sig = stamp(&f)?;
                    if previous.as_ref() == Some(&sig) {
                        return Ok(None);
                    }
                    let bytes = media.snapshot(&p, &sig, |f| small(f, extra::MAX_LYRICS))?;
                    previous = Some(sig);
                    Ok(Some(bytes))
                })
            })
        })
    }
    fn detail(&self, row: &Row, pos: usize, edits: &Overlay) -> Result<V> {
        self.render_detail(row, pos, edits, self.raw(row)?)
    }
    fn render_detail(&self, row: &Row, pos: usize, edits: &Overlay, entry: V) -> Result<V> {
        let V::Object(mut entry) = entry else {
            return Err(IO);
        };
        let mut data = entry.remove("data").ok_or(IO)?;
        row.summary(edits, pos, &mut data);
        if let V::Object(d) = &mut data {
            let mut tags = entry.remove("tags").ok_or(IO)?;
            if tags == V::Null && !edits.is_empty() {
                tags = V::Object(BTreeMap::new());
            }
            if let V::Object(fields) = &mut tags {
                let edited = edits.merge(pos, fields);
                if !edited.is_empty() {
                    d.insert("edited_fields".into(), V::Array(edited));
                }
            }
            d.insert("tags".into(), tags);
        }
        Ok(data)
    }
    // Only an explicit folio request visits sibling frames. Limit work even
    // when a release contains a very large set or unusually large tag blocks.
    fn release_notes(&self, row: &Row, edits: &Overlay) -> Result<Vec<V>> {
        let mut notes = Vec::new();
        let mut remaining = 2usize << 20;
        for (pos, other) in self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.release == row.release && r.id != row.id)
            .take(32)
        {
            let mut header = [0u8; 4];
            self.reader()?
                .read_exact_at(&mut header, other.offset)
                .map_err(|_| IO)?;
            let size = u32::from_le_bytes(header) as usize;
            if size > remaining || notes.len() == 4 {
                break;
            }
            remaining -= size;
            let detail = self.detail(other, pos, edits)?;
            extra::album_notes(detail.get("tags").ok_or(IO)?, &mut notes);
        }
        Ok(notes)
    }
    fn summary(&self, row: &Row, pos: usize, edits: &Overlay) -> Result<V> {
        let V::Object(mut entry) = self.raw(row)? else {
            return Err(IO);
        };
        let mut item = entry.remove("data").ok_or(IO)?;
        row.summary(edits, pos, &mut item);
        Ok(item)
    }

    fn search(&self, dir: &Path, req: &V) -> Result<V> {
        let query = match req.get("query") {
            None => "",
            Some(v) => v.as_str().ok_or(BAD)?,
        };
        let after = number(req, "after", Some(0))?;
        let limit = number(req, "limit", Some(48))? as usize;
        if query.chars().count() > 256 || after > i64::MAX as u64 || !(1..=200).contains(&limit) {
            return Err(BAD);
        }
        let filter = match req.get("release") {
            None | Some(V::Null) => None,
            Some(x) => Some(x.as_str().ok_or(BAD)?),
        };
        let result = self.overlay(dir);
        let source_only = result.is_err();
        let edits = result.unwrap_or_default();
        let q = fold(query);
        let words: Vec<_> = q.split_whitespace().collect();
        // Bulk edits often repeat one label on thousands of rows. Bound
        // scratch space independently of the collection and overlay sizes.
        let mut folded = HashMap::new();
        let mut items = Vec::new();
        let mut next = V::Null;
        let mut last = 0;
        let start = self.rows.partition_point(|r| r.seq <= after as usize);
        let window = if edits.is_empty() && !words.is_empty() {
            search_window(
                &self.ranges,
                &self.vocabulary,
                &words,
                start,
                self.rows.len(),
            )
        } else {
            start..self.rows.len()
        };
        for pos in window {
            let r = &self.rows[pos];
            if filter.is_some_and(|f| f != r.release.as_ref()) {
                continue;
            }
            if !words.is_empty() {
                let changed = if edits.is_empty() {
                    [None; SEARCH.len()]
                } else {
                    SEARCH.map(|name| r.edits(&edits, pos, name))
                };
                if !words.iter().all(|word| {
                    r.words.iter().any(|&token| {
                        let token = token as usize;
                        changed[token % SEARCH.len()].is_none()
                            && self.vocabulary[token / SEARCH.len()].starts_with(word)
                    }) || changed.iter().enumerate().any(|(index, values)| {
                        let Some(values) = values else { return false };
                        let inherited_year =
                            SEARCH[index] == "year" && edits.values(pos, "year").is_none();
                        values.iter().any(|v| {
                            let label = if inherited_year {
                                v.char_indices()
                                    .nth(4)
                                    .map_or(v.as_ref(), |(end, _)| &v[..end])
                            } else {
                                v.as_ref()
                            };
                            if folded.len() >= 1024 {
                                folded.clear();
                            }
                            folded
                                .entry(label)
                                .or_insert_with(|| fold(label))
                                .split_whitespace()
                                .any(|s| s.starts_with(word))
                        })
                    })
                }) {
                    continue;
                }
            }
            if items.len() == limit {
                next = V::from(last);
                break;
            }
            let mut item = self.summary(r, pos, &edits)?;
            if string(&item, "sha256")?.is_empty() {
                let hash = cached(dir, string(&item, "version")?)?;
                if let (Some(sha), V::Object(ref mut fields)) = (hash, &mut item) {
                    fields.insert("sha256".into(), sha.into());
                }
            }
            if let V::Object(ref mut fields) = item {
                fields.insert("catalog_generation".into(), self.generation.as_str().into());
                if source_only {
                    fields.insert("source_tags_only".into(), true.into());
                }
            }
            items.push(item);
            last = r.seq;
        }
        let mut page = object([("items", V::Array(items)), ("next", next)]);
        // Keep empty search/proxy replies byte-compatible with the health check.
        let display = if last == 0 {
            None
        } else {
            edits.generation(&self.generation)
        };
        if let (Some(generation), V::Object(fields)) = (&display, &mut page) {
            fields.insert("display_generation".into(), generation.as_str().into());
        }
        if after == 0 && query.is_empty() && filter.is_none() {
            if let (Some(previous), V::Object(fields)) =
                (req.get("shelf").and_then(V::as_str), &mut page)
            {
                let shelf = if previous == display.as_deref().unwrap_or(&self.generation) {
                    V::Null
                } else {
                    self.shelf(dir, &edits).unwrap_or(V::Null)
                };
                fields.insert("shelf".into(), shelf);
                fields.insert("previews".into(), dir.join("sleeves-v1").is_dir().into());
            }
        }
        Ok(page)
    }
}
struct Key {
    id: String,
    hash: String,
    sig: String,
}

fn cached(dir: &Path, key: &str) -> Result<Option<String>> {
    if !hex(key, 64) {
        return Err(BAD);
    }
    match private_file(&dir.join("verified").join(key)) {
        Ok(mut file) => {
            let value = String::from_utf8(small(&mut file, 64)?).map_err(|_| IO)?;
            if !hex(&value, 64) {
                return Err(IO);
            }
            Ok(Some(value))
        }
        Err("missing") => Ok(None),
        Err(e) => Err(e),
    }
}
struct Prior {
    id: Arc<str>,
    seq: usize,
    offset: u64,
    sig: Box<str>,
    folder: Arc<str>,
    hashed: bool,
    needs_origin: bool,
}
struct Scanner<'a> {
    dir: &'a Path,
    media: &'a Root,
    old: Option<(File, String)>,
    paths: HashMap<String, Prior>,
    sidecars: HashMap<Arc<str>, String>,
    mapping: HashMap<String, Key>,
    absent: HashMap<String, (String, usize)>,
    high: usize,
    count: usize,
    skipped: usize,
    reused: usize,
    defer: bool,
}
fn stamp(f: &File) -> Result<String> {
    file_stamp(f)
}
fn small(f: &mut File, maximum: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    f.take(maximum as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| IO)?;
    if buf.len() > maximum {
        return Err(BAD);
    }
    Ok(buf)
}
impl Scanner<'_> {
    // A remount can repeat a coarse stamp. Recheck both indexed and
    // previously prepared digests before reusing this recording.
    fn check_retained(&self, row: &Prior, path: &Path) -> Result<()> {
        let saved = frame_at(&self.old.as_ref().ok_or(IO)?.0, row.offset)?;
        let entry = parse(&saved.bytes)?;
        let data = entry.get("data").ok_or(IO)?;
        let expected = if row.hashed {
            string(data, "sha256")?.to_owned()
        } else if let Some(hash) = cached(self.dir, string(data, "version")?)? {
            hash
        } else {
            return Ok(());
        };
        self.media.snapshot(path, &row.sig, |f| {
            if digest(f).map_err(|_| IO)? != expected {
                return Err(CHANGED);
            }
            Ok(())
        })
    }

    // The source signature is unchanged, but the folder image or digest
    // policy changed. Preserve tags, edition and cursor. If a probe is still
    // necessary, carry the previously verified file hash into that path.
    fn refresh(
        &self,
        out: &mut impl Write,
        row: &Prior,
        folder: &str,
        side: Option<&str>,
        key: &mut Key,
    ) -> Result<bool> {
        let saved = frame_at(&self.old.as_ref().ok_or(IO)?.0, row.offset)?;
        let V::Object(mut item) = parse(&saved.bytes)? else {
            return Err(BAD);
        };
        let embedded = item.get("embedded").and_then(V::as_bool);
        let Some(V::Object(data)) = item.get_mut("data") else {
            return Err(BAD);
        };
        key.hash = data
            .get("sha256")
            .and_then(V::as_str)
            .ok_or(BAD)?
            .to_owned();
        if key.hash.is_empty() && !self.defer {
            let version = data.get("version").and_then(V::as_str).ok_or(BAD)?;
            let Some(prepared) = cached(self.dir, version)? else {
                return Ok(false);
            };
            key.hash = prepared;
            data.insert("sha256".into(), key.hash.clone().into());
        }
        // Keep the verified hash above, but only a fresh media probe can
        // distinguish an embedded picture from identical folder artwork.
        if row.needs_origin {
            return Ok(false);
        }
        if row.folder.as_ref() != folder {
            match embedded {
                Some(false) => {
                    data.insert("cover".into(), side.map(V::from).unwrap_or(V::Null));
                }
                Some(true) => {
                    let cover = data.get("cover").and_then(V::as_str).ok_or(BAD)?;
                    if !stored_art(self.dir, cover, None)? {
                        return Ok(false);
                    }
                }
                None => return Ok(false),
            }
            item.insert("folder".into(), folder.into());
        }
        frame(out, V::Object(item).stringify().as_bytes())?;
        Ok(true)
    }
    // With no writer stop at the first difference. An unchanged walk never
    // rewrites the snapshot or forces a live reader to rebuild its index.
    fn walk(
        &mut self,
        mut writer: Option<&mut BufWriter<&mut File>>,
        rel: &Path,
        depth: usize,
    ) -> Result<bool> {
        if depth > 128 {
            return Err(BAD);
        }
        let names = self.media.entries(rel)?;
        let mut folder = String::new();
        let mut side = None;
        for choice in [
            "cover.jpg",
            "cover.png",
            "folder.jpg",
            "folder.png",
            "front.jpg",
            "front.png",
        ] {
            if let Some(name) = names.iter().find(|n| n.eq_ignore_ascii_case(choice)) {
                let p = rel.join(name);
                let f = self.media.access(&p)?;
                folder = stamp(&f)?;
                let size = f.metadata().map_err(|_| IO)?.len();
                if size <= MAX_ART as u64 {
                    // A matching full file signature lets us check the private
                    // copy instead of reading and hashing both copies again.
                    if let Some(key) = self.sidecars.get(folder.as_str()) {
                        if self
                            .media
                            .snapshot(&p, &folder, |_| stored_art(self.dir, key, Some(size)))?
                        {
                            side = Some(key.clone());
                            break;
                        }
                    }
                    let data = self.media.snapshot(&p, &folder, |f| small(f, MAX_ART))?;
                    if image(&data).is_ok() {
                        side = Some(art(self.dir, &data)?);
                    }
                }
                break;
            }
        }
        let mut dirs = Vec::new();
        for name in names {
            let path = rel.join(name);
            #[cfg(unix)]
            let m = self
                .media
                .path
                .join(&path)
                .symlink_metadata()
                .map_err(|_| IO)?;
            #[cfg(windows)]
            let (m, handle) = self.media.inspect(&path)?;
            if m.is_dir() {
                dirs.push(path);
                continue;
            }
            if !m.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|x| x.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if mime(&ext).is_none() {
                continue;
            }
            #[cfg(unix)]
            let sig = signature(&m);
            #[cfg(windows)]
            let sig = file_stamp(&handle)?;
            let rel = path.to_str().ok_or(BAD)?;
            #[cfg(unix)]
            let weak = coarse(&m);
            #[cfg(windows)]
            let weak = false;
            if weak {
                if let Some(row) = self.paths.get(rel).filter(|r| r.sig.as_ref() == sig) {
                    self.check_retained(row, &path)?;
                }
            }
            let reusable = self.paths.get(rel).is_some_and(|row| {
                !row.needs_origin
                    && row.sig.as_ref() == sig
                    && row.folder.as_ref() == folder
                    && ((self.defer && !weak) || row.hashed)
            });
            let Some(out) = writer.as_deref_mut() else {
                if !reusable {
                    return Ok(false);
                }
                self.reused += 1;
                continue;
            };
            let prior = self.paths.remove(rel);
            if reusable {
                let row = prior.as_ref().ok_or(IO)?;
                let saved = frame_at(&self.old.as_ref().ok_or(IO)?.0, row.offset)?;
                // Preserve the exact checked frame, including its original
                // cursor and checksum, without reserializing the JSON.
                out.write_all(&saved.marker)
                    .and_then(|_| out.write_all(&saved.bytes))
                    .map_err(|_| IO)?;
                self.reused += 1;
                self.count += 1;
                continue;
            }
            let path_key = sha256(rel.as_bytes());
            let returning = self.absent.get(&path_key).cloned();
            let seq = match (prior.as_ref(), returning.as_ref()) {
                (Some(row), _) => row.seq,
                (_, Some((_, seq))) => *seq,
                _ => {
                    self.high = self
                        .high
                        .checked_add(1)
                        .filter(|n| *n <= 9_007_199_254_740_991)
                        .ok_or("range")?;
                    self.high
                }
            };
            let mut key = if let Some(row) = prior.as_ref() {
                let mut key = Key {
                    id: row.id.to_string(),
                    sig: row.sig.to_string(),
                    hash: String::new(),
                };
                if (!weak || row.hashed)
                    && key.sig == sig
                    && self.refresh(out, row, &folder, side.as_deref(), &mut key)?
                {
                    self.reused += 1;
                    self.count += 1;
                    continue;
                }
                key
            } else if let Some(old) = self.mapping.remove(&path_key) {
                old
            } else {
                Key {
                    id: match returning {
                        Some((id, _)) => id,
                        None => nonce()?,
                    },
                    hash: String::new(),
                    sig: String::new(),
                }
            };
            if sig != key.sig {
                key.hash.clear()
            }
            let info = self.media.snapshot(&path, &sig, |f| {
                let meta = probe::probe(f, &format!(".{ext}"))?;
                if (!self.defer || weak) && key.hash.is_empty() {
                    f.rewind().map_err(|_| IO)?;
                    key.hash = digest(f).map_err(|_| IO)?;
                }
                Ok(meta)
            });
            let info = match info {
                Ok(t) => t,
                Err("invalid") if prior.is_none() && key.sig.is_empty() => {
                    self.skipped += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let cover = if let Some(bytes) = &info.art {
                Some(art(self.dir, bytes)?)
            } else {
                side.clone()
            };
            let item = make_row(
                &self.media.path,
                rel,
                &sig,
                &folder,
                cover,
                seq,
                info,
                key,
                m.len(),
            )?;
            frame(out, item.stringify().as_bytes())?;
            self.absent.remove(&path_key);
            self.count += 1;
        }
        for dir in dirs {
            if !self.walk(writer.as_deref_mut(), &dir, depth + 1)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
fn migration(dir: &Path, root: &Root, scanner: &mut Scanner) -> Result<Option<V>> {
    let f = match private_file(&dir.join("migration.mpx")) {
        Ok(f) => f,
        Err("missing") if !dir.join("catalog.sqlite").try_exists().map_err(|_| IO)? => {
            return Ok(None)
        }
        Err(_) => return Err(IO),
    };
    let mut reader = BufReader::new(f);
    let mut line = Vec::new();
    let mut state = None;
    let mut expected = 0;
    let mut entries = None;
    let mut sequences = HashSet::new();
    let mut ids = HashSet::new();
    loop {
        line.clear();
        if reader
            .by_ref()
            .take(131073)
            .read_until(b'\n', &mut line)
            .map_err(|_| IO)?
            == 0
        {
            break;
        }
        if !line.ends_with(b"\n") {
            return Err(BAD);
        }
        let value = parse(&line)?;
        if state.is_none() {
            if string(&value, "identity")? != root.id {
                return Err(CHANGED);
            }
            expected = number(&value, "count", None)?;
            if value.get("entries").is_some() {
                entries = Some(number(&value, "entries", None)?);
            }
            state = Some(value.get("room").ok_or(BAD)?.clone());
        } else {
            let path = string(&value, "path")?;
            let id = string(&value, "id")?;
            let hash = string(&value, "sha256")?;
            if !hex(path, 64)
                || !hex(id, 32)
                || !(hash.is_empty() || hex(hash, 64))
                || !ids.insert(id.to_owned())
            {
                return Err(BAD);
            }
            let (seq, present) = if entries.is_some() {
                (
                    usize::try_from(number(&value, "seq", None)?).map_err(|_| BAD)?,
                    value.get("present").and_then(V::as_bool).ok_or(BAD)?,
                )
            } else {
                (ids.len(), true)
            };
            if seq == 0
                || seq > 9007199254740991
                || !sequences.insert(seq)
                || scanner
                    .absent
                    .insert(path.into(), (id.into(), seq))
                    .is_some()
            {
                return Err(BAD);
            }
            scanner.high = scanner.high.max(seq);
            if present
                && scanner
                    .mapping
                    .insert(
                        path.into(),
                        Key {
                            id: id.into(),
                            // Copy identity and signature are migration hints. Never
                            // accept an exported digest as verification of the audio.
                            hash: String::new(),
                            sig: string(&value, "sig")?.into(),
                        },
                    )
                    .is_some()
            {
                return Err(BAD);
            }
        }
    }
    if state.is_none()
        || scanner.mapping.len() as u64 != expected
        || ids.len() as u64 != entries.unwrap_or(expected)
    {
        return Err(BAD);
    }
    let room = state.as_ref().ok_or(BAD)?;
    let member = |v: &V| v.as_str().is_some_and(|id| ids.contains(id));
    if room
        .get("track")
        .is_some_and(|t| t != &V::Null && !member(t))
        || !room
            .get("queue")
            .and_then(V::as_array)
            .ok_or(BAD)?
            .iter()
            .all(member)
    {
        return Err(CHANGED);
    }
    Ok(state)
}
#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_CATALOG_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn sync_catalog_dir(parent: &File) -> Result<()> {
    #[cfg(test)]
    if FAIL_CATALOG_SYNC.replace(false) {
        return Err(IO);
    }
    #[cfg(unix)]
    return parent.sync_all().map_err(|_| IO);
    // Windows flushes the staged file and uses MOVEFILE_WRITE_THROUGH.
    #[cfg(windows)]
    file_id(parent).map(drop)
}

pub fn scan(dir: &Path, source: &Path, defer: bool) -> Result<usize> {
    scan_with_origins(dir, source, defer, true)
}

// A retained publication can pin the exact catalog file. Keep the same
// change detection at startup without rewriting an otherwise unchanged
// catalog solely for cover provenance. An explicit scan opts into repair.
#[cfg(unix)]
pub(crate) fn scan_at_startup(dir: &Path, source: &Path, defer: bool) -> Result<usize> {
    scan_with_origins(dir, source, defer, false)
}

fn scan_with_origins(
    dir: &Path,
    source: &Path,
    defer: bool,
    repair_origins: bool,
) -> Result<usize> {
    if !dir.is_absolute() || dir.canonicalize().map_err(|_| IO)? != dir || dir.starts_with(source) {
        return Err(BAD);
    }
    let media = Root::bind(source, None)?;
    let artdir = dir.join("art");
    subdir(&artdir)?;
    subdir(&dir.join("verified"))?;
    let _guard = lock(&artdir)?;
    // An interrupted scan can leave a candidate behind. Remove it early, so
    // that servers are ready for the next one.
    #[cfg(unix)]
    let _ = std::fs::remove_file(dir.join(NEXT));
    if let Some(count) = crate::runtime::resume_catalog(dir, source)? {
        if defer {
            return Ok(count);
        }
        // A recovered first start may contain only deferred digests.
        // Finish the full scan requested by the operator after recovery.
    }
    let mut paths = HashMap::new();
    let mut folders = Vocabulary::default();
    let mut sidecars = HashMap::new();
    let mut high = 0;
    let old = match Snapshot::read(dir, CATALOG, None, |offset, seq, id, item, data| {
        // Require the same projection fields as the reader, even on a no-op.
        string(item, "words")?;
        for field in SEARCH[..6].iter().copied().chain(["release"]) {
            string(data, field)?;
        }
        item.get("tags").ok_or(IO)?;
        let hash = string(data, "sha256")?;
        if !hash.is_empty() && !hex(hash, 64) {
            return Err(BAD);
        }
        let row = Prior {
            offset,
            seq,
            id,
            sig: string(item, "sig")?.into(),
            folder: folders.label(string(item, "folder")?),
            hashed: !hash.is_empty(),
            needs_origin: repair_origins
                && matches!(data.get("cover"), Some(V::Str(_)))
                && item.get("embedded").and_then(V::as_bool).is_none(),
        };
        // Only non-embedded rows identify the selected folder image.
        if !row.folder.is_empty() && item.get("embedded") == Some(&V::Bool(false)) {
            if let Some(V::Str(key)) = data.get("cover") {
                sidecars
                    .entry(row.folder.clone())
                    .or_insert_with(|| key.clone());
            }
        }
        if paths
            .insert(string(item, "path")?.to_owned(), row)
            .is_some()
        {
            return Err(BAD);
        }
        high = high.max(seq);
        Ok(())
    }) {
        Ok(i) => Some(i),
        Err("missing") => None,
        Err(e) => return Err(e),
    };
    drop(folders);
    let mut absent = HashMap::new();
    let old_file = if let Some(i) = old {
        if i.root != source || i.identity != media.id {
            return Err(CHANGED);
        }
        absent = i.absent;
        high = high.max(absent.values().map(|entry| entry.1).max().unwrap_or(0));
        Some((i.file, i.stamp))
    } else {
        None
    };
    let before = old_file.as_ref().map(|old| old.1.clone());
    let check_inputs = || {
        Root::bind(source, Some(&media.id))?;
        if let Some(expected) = &before {
            if stamp(&private_file(&dir.join(CATALOG))?)? != *expected {
                return Err(CHANGED);
            }
        }
        Ok(())
    };
    let mut scanner = Scanner {
        dir,
        media: &media,
        old: old_file,
        paths,
        sidecars,
        mapping: HashMap::new(),
        high,
        absent,
        count: 0,
        reused: 0,
        skipped: 0,
        defer,
    };
    let mut state = None;
    if scanner.old.is_some() {
        // A missing file is detected by the count even when all surviving
        // rows match. The publishing pass will verify each missing path.
        if scanner.walk(None, Path::new(""), 0)? && scanner.reused == scanner.paths.len() {
            // A previous publish can have renamed the snapshot successfully
            // but failed to sync its directory. Retry that barrier even when
            // no new snapshot needs to be written.
            let parent = state_fd(dir)?;
            check_inputs()?;
            sync_catalog_dir(&parent)?;
            return Ok(scanner.reused);
        }
        scanner.reused = 0;
    } else {
        state = migration(dir, &media, &mut scanner)?
    }
    let header = object([
        ("identity", media.id.clone().into()),
        ("root", source.to_str().ok_or(BAD)?.into()),
    ]);
    let fill = |out: &mut File| {
        out.write_all(MAGIC).map_err(|_| IO)?;
        frame(out, header.stringify().as_bytes())?;
        let pos = out.stream_position().map_err(|_| IO)?;
        out.write_all(&[0; 8]).map_err(|_| IO)?;
        let mut buffered = BufWriter::with_capacity(128 * 1024, &mut *out);
        if !scanner.walk(Some(&mut buffered), Path::new(""), 0)? {
            return Err(CHANGED);
        }
        buffered.flush().map_err(|_| IO)?;
        drop(buffered);
        if !scanner.mapping.is_empty()
            || scanner.count == 0 && (!scanner.paths.is_empty() || scanner.skipped > 0)
        {
            return Err(CHANGED);
        }
        // Only genuine removals become tombstones, never an inaccessible path.
        for (path, row) in &scanner.paths {
            check_missing(&media, Path::new(path))?;
            scanner
                .absent
                .insert(sha256(path.as_bytes()), (row.id.to_string(), row.seq));
        }
        check_inputs()?;
        // Windows can refuse to replace an open file. Release this scanner's
        // reader only after the last frame and both identity checks. The
        // writer lock still spans publication.
        #[cfg(windows)]
        drop(scanner.old.take());
        out.write_all(&(scanner.absent.len() as u64).to_le_bytes())
            .map_err(|_| IO)?;
        for (key, (id, seq)) in &scanner.absent {
            frame(
                out,
                object([
                    ("path", key.as_str().into()),
                    ("id", id.as_str().into()),
                    ("seq", (*seq).into()),
                ])
                .stringify()
                .as_bytes(),
            )?;
        }
        out.seek(SeekFrom::Start(pos)).map_err(|_| IO)?;
        out.write_all(&(scanner.count as u64).to_le_bytes())
            .map_err(|_| IO)?;
        // Readers now load this catalog next to their old one, perhaps in the
        // same container. Do not hold the lookups of this scan meanwhile.
        scanner.paths = HashMap::new();
        scanner.sidecars = HashMap::new();
        scanner.absent = HashMap::new();
        Ok(())
    };
    crate::runtime::publish_catalog(dir, source, state.as_ref(), fill, check_inputs)?;
    crate::runtime::report_publication(&format!(
        "{{\"event\":\"catalog_published\",\"catalog_count\":{},\"unchanged\":{},\"skipped\":{}}}\n",
        scanner.count, scanner.reused, scanner.skipped
    ));
    Ok(scanner.count)
}

// These are observations of the existing read path. The callback cannot
// change the requested range, bypass validation or initiate another read.
pub(crate) enum ReadStep {
    Catalog,
    Reading,
    Read,
    Changed,
    Unavailable,
}

// Keep the last recording's block checksums, never a source handle or audio.
// An equal path, size and timestamp cannot authorize bytes after a remount.
#[cfg(unix)]
struct Checked {
    hash: String,
    size: u64,
    blocks: Vec<String>,
}

#[cfg(unix)]
#[derive(Default)]
pub(crate) struct RangeChecks(Mutex<Option<Arc<Checked>>>);

#[cfg(unix)]
impl RangeChecks {
    #[cfg(test)]
    pub(crate) fn assert_table_retained(&self, hash: &str, run: impl FnOnce()) {
        let before = self.0.lock().unwrap().clone().unwrap();
        assert_eq!(before.hash, hash);
        run();
        let after = self.0.lock().unwrap();
        assert!(Arc::ptr_eq(&before, after.as_ref().unwrap()));
    }

    // Preparation (an empty range) always rechecks the entire recording.
    // A warm read still verifies every overlapping block from this descriptor.
    pub(crate) fn read(
        &self,
        file: &File,
        hash: &str,
        size: u64,
        range: std::ops::Range<u64>,
    ) -> Result<Vec<u8>> {
        const BLOCK: u64 = 128 * 1024;
        if range.start > range.end
            || range.end > size
            || range.end - range.start > crate::transport::MAX_BLOCK as u64
        {
            return Err(BAD);
        }
        let retained = self
            .0
            .lock()
            .map_err(|_| IO)?
            .clone()
            .filter(|c| c.hash == hash && c.size == size);
        // A repeat prepare must still hash every byte from this descriptor.
        // Only the block table, already bound to that digest, can be reused.
        let build_table = retained.is_none() && size <= 2 << 30;
        let cached = retained.filter(|_| !range.is_empty());
        let mut whole = crate::codec::Sha256::new();
        let mut blocks = Vec::new();
        let mut result = Vec::with_capacity((range.end - range.start) as usize);
        let mut block = vec![0; BLOCK as usize];
        let mut start = if cached.is_some() {
            range.start / BLOCK * BLOCK
        } else {
            0
        };
        let end = if cached.is_some() { range.end } else { size };
        while start < end {
            let next = start.saturating_add(BLOCK).min(size);
            let bytes = &mut block[..(next - start) as usize];
            file.read_exact_at(bytes, start).map_err(|_| IO)?;
            if let Some(c) = &cached {
                if c.blocks.get((start / BLOCK) as usize) != Some(&sha256(bytes)) {
                    return Err(CHANGED);
                }
            } else {
                whole.update(bytes);
                if build_table {
                    blocks.push(sha256(bytes));
                }
            }
            let lo = range.start.max(start);
            let hi = range.end.min(next);
            if lo < hi {
                result.extend_from_slice(&bytes[(lo - start) as usize..(hi - start) as usize]);
            }
            start = next;
        }
        if cached.is_none() {
            if whole.finish() != hash {
                return Err(CHANGED);
            }
            if !blocks.is_empty() {
                *self.0.lock().map_err(|_| IO)? = Some(Arc::new(Checked {
                    hash: hash.into(),
                    size,
                    blocks,
                }));
            }
        }
        Ok(result)
    }
}

pub struct Engine {
    #[cfg(unix)]
    checks: RangeChecks,
    dir: PathBuf,
    current: Arc<Mutex<Arc<Index>>>,
    loading: Mutex<()>,
    #[cfg(unix)]
    ahead: Arc<Ahead>,
}
/// Loads a waiting catalog while requests still use the published one.
#[cfg(unix)]
#[derive(Default)]
struct Ahead {
    next: Mutex<Option<Index>>,
    retired: Mutex<Vec<Arc<Index>>>,
}
#[cfg(unix)]
impl Ahead {
    fn watch(ahead: &Weak<Self>, current: &Weak<Mutex<Arc<Index>>>, dir: &Path) {
        let mut lock = None;
        let mut tried: Option<(String, Instant)> = None;
        while let (Some(ahead), Some(current)) = (ahead.upgrade(), current.upgrade()) {
            let waiting = private_file(&dir.join(NEXT)).and_then(|f| stamp(&f)).ok();
            let seen = tried.as_ref().map(|(stamp, _)| stamp);
            if seen.is_some() && seen != waiting.as_ref() {
                // It was published, or its scan failed. Without a request in
                // between, the next scan would otherwise add a third index.
                let _ = ahead.adopt(dir, &current);
                ahead.keep(None);
                tried = None;
            }
            ahead.free_unused();
            // A scan that was interrupted never publishes its candidate.
            let abandoned = tried.as_ref().is_some_and(|(_, at)| at.elapsed() > READERS);
            match waiting {
                Some(new) if tried.is_none() => {
                    // An invalid candidate is refused again once published.
                    ahead.keep(Index::load(dir, NEXT, None, pace()).ok());
                    tried = Some((new, Instant::now()));
                    lock = None;
                }
                Some(_) if !abandoned => {}
                _ => {
                    ahead.keep(None);
                    if lock.is_none() {
                        lock = crate::storage::reading(dir).ok();
                    }
                }
            }
            drop((ahead, current));
            // The scan publishes as soon as every server has let go. Be ready
            // for another one right after it.
            std::thread::sleep(Duration::from_millis(match lock {
                None if !abandoned => 10,
                _ => 250,
            }));
        }
    }
    /// Take the index that was loaded and checked before this publication.
    /// Its open file keeps the inode in use, and renaming a file changes only
    /// its change time, the last part of a stamp. Any other difference needs a
    /// complete load.
    fn adopt(&self, dir: &Path, current: &Mutex<Arc<Index>>) -> Result<Option<Arc<Index>>> {
        // Without the background work a request can still load the catalog.
        let Ok(mut slot) = self.next.lock() else {
            return Ok(None);
        };
        // Look again now. While this thread waited, another one may have taken
        // it, or a newer catalog may have been published.
        let seen = catalog_stamp(dir)?;
        let old = Arc::clone(&*current.lock().map_err(|_| IO)?);
        if old.stamp == seen {
            return Ok(Some(old));
        }
        let file = |a: &str| a.rsplit_once('/').map(|v| v.0.to_owned());
        let Some(mut next) = slot.take_if(|next| {
            file(&next.stamp) == file(&seen)
                && next.root == old.root
                && next.identity == old.identity
        }) else {
            return Ok(None);
        };
        next.collection = crate::runtime::collection_label(dir, &seen, &next.identity).ok();
        next.stamp = seen;
        let next = Arc::new(next);
        *current.lock().map_err(|_| IO)? = Arc::clone(&next);
        if let Ok(mut retired) = self.retired.lock() {
            retired.push(old);
        }
        Ok(Some(next))
    }
    /// The last holder of an index pays for freeing it, about 100 ms for
    /// 100,000 rows on a small server. Never leave that to a request.
    fn free_unused(&self) {
        let unused = self.retired.lock().map(|mut all| {
            let (unused, used) = std::mem::take(&mut *all)
                .into_iter()
                .partition::<Vec<_>, _>(|i| Arc::strong_count(i) == 1);
            *all = used;
            unused
        });
        for index in unused.into_iter().flatten().filter_map(Arc::into_inner) {
            index.free();
        }
    }
    fn keep(&self, index: Option<Index>) {
        let old = self
            .next
            .lock()
            .map(|mut next| std::mem::replace(&mut *next, index));
        if let Ok(Some(old)) = old {
            old.free();
        }
    }
}
#[cfg(unix)]
impl Index {
    fn free(self) {
        let mut pause = pace();
        self.rows.into_iter().for_each(|row| {
            drop(row);
            pause();
        });
        self.ids.into_iter().for_each(|id| {
            drop(id);
            pause();
        });
    }
}
/// Use at most a third of one processor. A container can have a small limit
/// that its audio requests share with this work. Pauses are few, because a
/// system can stretch each one for a process in the background.
#[cfg(unix)]
fn pace() -> impl FnMut() {
    let mut since = Instant::now();
    move || {
        let busy = since.elapsed();
        if busy >= Duration::from_millis(8) {
            std::thread::sleep(busy * 2);
            since = Instant::now();
        }
    }
}
impl Engine {
    pub fn open(dir: &Path) -> Result<Self> {
        Self::load(dir, None)
    }
    pub(crate) fn open_published(dir: &Path, pin: &str) -> Result<Self> {
        Self::load(dir, Some(pin))
    }
    fn load(dir: &Path, expected: Option<&str>) -> Result<Self> {
        let index = Index::read(dir, expected)?;
        Ok(Self {
            dir: dir.into(),
            #[cfg(unix)]
            checks: RangeChecks::default(),
            current: Arc::new(Mutex::new(Arc::new(index))),
            loading: Mutex::new(()),
            #[cfg(unix)]
            ahead: Arc::default(),
        })
    }
    /// For a process that keeps serving. Scans wait for it to load a new
    /// catalog before they publish it. Without this, or on Windows, the first
    /// request after a scan loads the catalog.
    pub fn stay_ready(&self) {
        #[cfg(unix)]
        {
            let (ahead, dir) = (Arc::downgrade(&self.ahead), self.dir.clone());
            let current = Arc::downgrade(&self.current);
            let _ = std::thread::Builder::new()
                .name("catalog".into())
                .spawn(move || Ahead::watch(&ahead, &current, &dir));
        }
    }
    fn index(&self) -> Result<Arc<Index>> {
        self.active(false)
    }
    fn active(&self, playback: bool) -> Result<Arc<Index>> {
        let stamp = || catalog_stamp(&self.dir);
        let current = || self.current.lock().map(|i| Arc::clone(&*i)).map_err(|_| IO);
        let active = current()?;
        if stamp()? == active.stamp {
            return Ok(active);
        }
        if active.published {
            return Err(CHANGED);
        }
        #[cfg(unix)]
        if let Some(next) = self.ahead.adopt(&self.dir, &self.current)? {
            return Ok(next);
        }
        // A new request has already seen a different publication. The old
        // snapshot can still name removed recordings, even with a valid hash.
        // Let playback refresh instead of queuing behind a full index rebuild.
        let _gate = match self.loading.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::WouldBlock) if playback => return Err(CHANGED),
            Err(std::sync::TryLockError::WouldBlock) => self.loading.lock().map_err(|_| IO)?,
            Err(_) => return Err(IO),
        };
        drop(active);
        let old = current()?;
        if stamp()? == old.stamp {
            return Ok(old);
        }
        let next = Arc::new(Index::read(&self.dir, None)?);
        // From this check on, nothing newer can be adopted and then lost.
        #[cfg(unix)]
        let _slot = self.ahead.next.lock();
        if old.root != next.root || old.identity != next.identity || stamp()? != next.stamp {
            return Err(CHANGED);
        }
        *self.current.lock().map_err(|_| IO)? = Arc::clone(&next);
        Ok(next)
    }
    pub fn count(&self) -> usize {
        self.index().map(|i| i.rows.len()).unwrap_or(0)
    }
    pub fn source(&self) -> Result<PathBuf> {
        Ok(self.index()?.media()?.path)
    }
    // Pin both Arcs for the complete pass. Independent per-track requests
    // could otherwise mix revisions if edits appear and disappear mid-scan.
    pub(crate) fn visit_coverage(
        &self,
        mut visit: impl FnMut(&V, &V) -> Result<()>,
    ) -> Result<usize> {
        let index = self.index()?;
        let edits = index.overlay(&self.dir)?;
        index.media()?;
        let mut paths = HashSet::new();
        for (pos, row) in index.rows.iter().enumerate() {
            if !paths.insert(row.rel.as_ref()) {
                return Err(BAD);
            }
            let entry = index.raw(row)?;
            let data = entry.get("data").ok_or(BAD)?;
            let version = string(data, "version")?;
            let digest = string(data, "sha256")?;
            if version != sha256(format!("{}{}", row.id, row.sig).as_bytes())
                || (!digest.is_empty() && !hex(digest, 64))
            {
                return Err(BAD);
            }
            // Observe a cached digest if present, without asking for audio.
            if digest.is_empty() {
                cached(&self.dir, version)?;
            }
            // A replacement must never hide a damaged source tag list.
            extra::validate_coverage_tags(entry.get("tags").ok_or(IO)?)?;
            let lyrics = index.track_lyrics(row, &entry, true)?;
            let detail = index.render_detail(row, pos, &edits, entry)?;
            visit(&detail, &lyrics)?;
        }
        index.media()?;
        let file = index.reader()?;
        if stamp(&file)? != index.stamp || !Arc::ptr_eq(&index, &self.index()?) {
            return Err(CHANGED);
        }
        Ok(index.rows.len())
    }
    fn checksum(&self, idx: &Index, row: &Row, prepare: bool) -> Result<String> {
        // A known digest describes the indexed copy, even when it is offline.
        // Only explicit preparation needs a fresh binding here. Range reads
        // and first-time hashing already check it around their own I/O.
        let known = |hash: String| {
            if prepare {
                idx.media()?.snapshot(row.rel.as_ref(), &row.sig, |_file| {
                    #[cfg(unix)]
                    {
                        let m = _file.metadata().map_err(|_| IO)?;
                        if coarse(&m) {
                            self.checks.read(_file, &hash, m.len(), 0..0)?;
                        }
                    }
                    Ok(())
                })?;
            }
            Ok(hash)
        };
        let value = idx.raw(row)?.get("data").ok_or(IO)?.clone();
        let hash = string(&value, "sha256")?;
        if !hash.is_empty() {
            return known(hash.to_owned());
        }
        let key = string(&value, "version")?;
        if !hex(key, 64) {
            return Err(BAD);
        }
        let path = self.dir.join("verified").join(key);
        if let Some(value) = cached(&self.dir, key)? {
            return known(value);
        }
        if !prepare {
            return Ok(String::new());
        }
        let h = idx.media()?.snapshot(row.rel.as_ref(), &row.sig, |f| {
            // Older deferred catalogs have no anchor for an ambiguous stamp.
            // Require an explicit scan of the selected source first.
            #[cfg(unix)]
            if coarse(&f.metadata().map_err(|_| IO)?) {
                return Err(CHANGED);
            }
            digest(f).map_err(|_| IO)
        })?;
        store(&path, h.as_bytes())?;
        Ok(h)
    }
    // Selection grants bind the published catalog, not a path or a row number.
    pub(crate) fn published(&self) -> Result<bool> {
        Ok(self.active(true)?.published)
    }

    pub(crate) fn catalog_generation(&self) -> Result<String> {
        Ok(self.active(true)?.generation.clone())
    }

    // The generation check and the I/O must use the same Arc. Checking the
    // current index and then looking up the row again in a new one could
    // prepare the replacement copy before detecting a stale selection.
    fn selected_index(&self, generation: &str) -> Result<Arc<Index>> {
        let index = self.active(true)?;
        if index.generation != generation {
            return Err(CHANGED);
        }
        Ok(index)
    }

    pub(crate) fn selected_detail(&self, generation: &str, id: &str) -> Result<V> {
        let index = self.selected_index(generation)?;
        let row = index.entry(id)?;
        let overlay = index.overlay(&self.dir);
        let source_only = overlay.is_err();
        // Use the same bounded catalog row as search. Do not serialize the
        // original tag map just to discard it at the listener boundary.
        let mut item = index.summary(row, index.ids[id], &overlay.unwrap_or_default())?;
        let V::Object(fields) = &mut item else {
            return Err(IO);
        };
        if source_only {
            fields.insert("source_tags_only".into(), true.into());
        }
        fields.insert("sha256".into(), self.checksum(&index, row, true)?.into());
        Ok(item)
    }

    pub(crate) fn selected_audio(
        &self,
        generation: &str,
        req: &V,
    ) -> Result<crate::transport::Block> {
        let index = self.selected_index(generation)?;
        self.audio_block(&index, req, |_| {})
    }

    pub(crate) fn audio(&self, req: &V) -> Result<crate::transport::Block> {
        self.observed_audio(req, |_, _| {})
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn current_index(&self) -> Option<std::sync::Weak<Index>> {
        self.current
            .try_lock()
            .ok()
            .map(|index| Arc::downgrade(&index))
    }

    pub(crate) fn observed_audio(
        &self,
        req: &V,
        mut observe: impl FnMut(ReadStep, &Arc<Index>),
    ) -> Result<crate::transport::Block> {
        let index = self.active(true)?;
        observe(ReadStep::Catalog, &index);
        self.audio_block(&index, req, |step| observe(step, &index))
    }

    fn audio_block(
        &self,
        index: &Index,
        req: &V,
        mut observe: impl FnMut(ReadStep),
    ) -> Result<crate::transport::Block> {
        let r = index.entry(string(req, "track")?)?;
        let raw = index.raw(r)?;
        let t = raw.get("data").ok_or(IO)?;
        let size = number(t, "size", None)?;
        let offset = number(req, "offset", None)?;
        let count = number(req, "count", None)?;
        if !(1..=crate::transport::MAX_BLOCK as u64).contains(&count) {
            return Err(BAD);
        }
        if offset >= size {
            return Err("range");
        }
        let hash = self.checksum(index, r, false)?;
        if hash.is_empty() || hash != string(req, "sha256")? {
            return Err(CHANGED);
        }
        observe(ReadStep::Reading);
        let bytes = index.media().and_then(|media| {
            media.snapshot(r.rel.as_ref(), &r.sig, |f| {
                let length = count.min(size - offset);
                #[cfg(unix)]
                {
                    let m = f.metadata().map_err(|_| IO)?;
                    if m.len() != size {
                        return Err(CHANGED);
                    }
                    if coarse(&m) {
                        return self.checks.read(f, &hash, size, offset..offset + length);
                    }
                }
                let mut buf = vec![0; length as usize];
                f.read_exact_at(&mut buf, offset).map_err(|_| IO)?;
                Ok(buf)
            })
        });
        observe(match &bytes {
            Ok(_) => ReadStep::Read,
            Err(code) if *code == CHANGED => ReadStep::Changed,
            Err(_) => ReadStep::Unavailable,
        });
        let bytes = bytes?;
        Ok(crate::transport::Block {
            mime: string(t, "mime")?.into(),
            hash,
            size,
            bytes,
        })
    }

    pub fn request(&self, req: &V) -> Result<V> {
        self.request_before_publish(req, || {})
    }

    pub(crate) fn request_before_publish(
        &self,
        req: &V,
        before_publish: impl FnOnce(),
    ) -> Result<V> {
        let op = string(req, "op")?;
        let index = self.active(matches!(op, "control" | "state" | "read"))?;
        let row = || index.entry(string(req, "track")?);
        let mut answer = match op {
            "playlists" => {
                crate::playlists::request(&self.dir, req, |id| index.ids.contains_key(id))
            }
            "state" | "control" => {
                before_publish();
                room::request(&self.dir, req, &index.stamp, |id| {
                    index.ids.contains_key(id)
                })
            }
            "previews" => index.previews(&self.dir, req),
            "search" => index.search(&self.dir, req),
            "organize" => {
                let reviewed = if let Some(review) = req.get("review") {
                    let r = index.entry(string(review, "id")?)?;
                    if string(review, "catalog_generation")? != index.generation
                        || string(review, "release")? != r.release.as_ref()
                        || string(review, "version")?
                            != sha256(format!("{}{}", r.id, r.sig).as_bytes())
                    {
                        return Err(CHANGED);
                    }
                    // A rescan may not yet have noticed a replaced recording.
                    index
                        .media()?
                        .snapshot(r.rel.as_ref(), &r.sig, |_| Ok(()))?;
                    Some((
                        r,
                        extra::source_credit(
                            index.raw(r)?.get("tags").ok_or(IO)?,
                            string(review, "role")?,
                        )?,
                    ))
                } else {
                    None
                };
                let organizer = index.organizer()?;
                if catalog_stamp(&self.dir)? != index.stamp {
                    return Err(CHANGED);
                }
                let mut reply = organizer.checked_request(
                    &self.dir,
                    req,
                    reviewed.is_some_and(|(_, occupied)| occupied),
                    || {
                        before_publish();
                        if let Some((r, _)) = reviewed {
                            // Reopen through the pinned root at the actual commit point.
                            index
                                .media()?
                                .snapshot(r.rel.as_ref(), &r.sig, |_| Ok(()))?;
                        }
                        Ok(())
                    },
                )?;
                // The same path can refer to new bytes in another window.
                // Pair every returned ID with its version from THIS snapshot.
                let versions = reply
                    .get("ids")
                    .and_then(V::as_array)
                    .ok_or(IO)?
                    .iter()
                    .map(|id| {
                        let r = index.entry(id.as_str().ok_or(IO)?)?;
                        Ok(V::from(sha256(format!("{}{}", r.id, r.sig).as_bytes())))
                    })
                    .collect::<Result<Vec<_>>>()?;
                if let V::Object(ref mut fields) = reply {
                    fields.insert("versions".into(), V::Array(versions));
                    fields.insert(
                        "catalog_generation".into(),
                        index.generation.as_str().into(),
                    );
                }
                Ok(reply)
            }
            "detail" => {
                let r = row()?;
                // Damaged edits must never prevent preparing the original.
                let result = index.overlay(&self.dir);
                let source_only = result.is_err();
                let edits = result.unwrap_or_default();
                let mut data = index.detail(r, index.ids[&r.id], &edits)?;
                if let V::Object(ref mut d) = data {
                    if source_only {
                        d.insert("source_tags_only".into(), true.into());
                    }
                    if req.get("context").and_then(V::as_bool) == Some(true) {
                        let notes = index.release_notes(r, &edits)?;
                        if !notes.is_empty() {
                            d.insert("release_notes".into(), V::Array(notes));
                        }
                    }
                    let prepare = req.get("prepare").and_then(V::as_bool) == Some(true);
                    d.insert("sha256".into(), self.checksum(&index, r, prepare)?.into());
                }
                Ok(data)
            }
            "artist" => {
                let name = string(req, "name")?;
                let target = name.trim().to_lowercase();
                let overlay = index.overlay(&self.dir);
                let source_only = overlay.is_err();
                let edits = overlay.unwrap_or_default();
                let mut error = None;
                let tracks = index
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(pos, r)| r.by_artist(&edits, *pos, &target))
                    .filter_map(|(pos, r)| match index.detail(r, pos, &edits) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            error = Some(e);
                            None
                        }
                    });
                let mut info = extra::artist(name, tracks)?;
                if let Some(e) = error {
                    return Err(e);
                }
                if let V::Object(fields) = &mut info {
                    if source_only {
                        fields.insert("source_tags_only".into(), true.into());
                    }
                }
                Ok(info)
            }
            "lyrics" => {
                let r = row()?;
                let entry = index.raw(r)?;
                if let Some(version) = req.get("version") {
                    if entry.get("data").and_then(|data| data.get("version")) != Some(version) {
                        return Err(CHANGED);
                    }
                }
                let prefer_timed = req.get("prefer_timed").and_then(V::as_bool) == Some(true);
                index.track_lyrics(r, &entry, prefer_timed)
            }
            "cover" => {
                let id = string(req, "hash")?;
                if !index.covers.contains(id) {
                    return Err("missing");
                }
                let bytes = small(&mut private_file(&self.dir.join("art").join(id))?, MAX_ART)?;
                if sha256(&bytes) != id {
                    return Err(CHANGED);
                }
                Ok(object([
                    ("mime", image(&bytes)?.into()),
                    ("data", base64(&bytes).into()),
                ]))
            }
            "read" => Ok(self.audio_block(&index, req, |_| {})?.legacy()),
            _ => Err(BAD),
        }?;
        // Only the first-party view requests this optional field. Keep
        // legacy clients, health checks and published readers unchanged.
        if matches!(op, "search" | "detail" | "state")
            && req.get("collection").and_then(V::as_bool) == Some(true)
        {
            if let (Some(label), V::Object(fields)) = (&index.collection, &mut answer) {
                // The catalog can stay open while its identifying marker
                // disappears or the storage location is being restored.
                let verified =
                    crate::runtime::collection_label(&self.dir, &index.stamp, &index.identity);
                if verified.as_ref() == Ok(label) {
                    fields.insert("collection".into(), label.as_str().into());
                }
            }
        }
        Ok(answer)
    }
}

#[cfg(test)]
#[test]
fn facet_batches_require_a_measured_platform_and_spare_capacity() {
    assert!(!Index::overlap_facets(4095, || unreachable!()));
    for cpus in [None, Some(1), Some(2)] {
        assert!(!Index::overlap_facets(4096, || cpus));
    }
    let supported = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    assert_eq!(Index::overlap_facets(4096, || Some(3)), supported);
    assert_eq!(Index::overlap_facets(100_000, || Some(16)), supported);
}

#[cfg(test)]
impl Engine {
    // Exercise both builders on the already opened file, including failures
    // between opening the index and its first lazy metadata read.
    pub(crate) fn prime_facets(&self, overlap: bool) -> Result<()> {
        let index = self.current.lock().map_err(|_| IO)?;
        index
            .facets
            .get_or_init(|| {
                if overlap {
                    index.build_facets()
                } else {
                    index.build_serial_facets()
                }
            })
            .as_ref()
            .map(|_| ())
            .map_err(|e| *e)
    }

    #[cfg(unix)]
    pub(crate) fn during_adoption<T>(&self, test: impl FnOnce() -> T) -> T {
        let _slot = self.ahead.next.lock().unwrap();
        test()
    }
    // (a catalog is loaded ahead, replaced indexes that are not freed yet)
    #[cfg(unix)]
    pub(crate) fn ahead(&self) -> (bool, usize) {
        let next = self.ahead.next.lock().unwrap().is_some();
        (next, self.ahead.retired.lock().unwrap().len())
    }

    // Model a second reader validating a replacement. Release the loader
    // even if a regression blocks a request instead of returning promptly.
    pub(crate) fn during_reload(&self, run: impl FnOnce()) {
        use std::{sync::mpsc, thread, time::Duration};
        thread::scope(|scope| {
            let (ready, wait) = mpsc::sync_channel(0);
            let (done, release) = mpsc::channel();
            let loader = scope.spawn(move || {
                let _guard = self.loading.lock().unwrap();
                ready.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
            });
            wait.recv().unwrap();
            run();
            done.send(()).unwrap();
            loader.join().unwrap();
        });
    }
}

#[cfg(test)]
mod prefix_tests {
    use super::*;

    #[test]
    fn windows_preserve_all_potential_hits_even_with_interleaved_terms() {
        let terms: Vec<Arc<str>> = ["arc", "arch", "aria", "été", "星"]
            .iter()
            .copied()
            .map(Into::into)
            .collect();
        let ranges = vec![
            Span {
                term: 0,
                first: 2,
                end: 6,
            },
            Span {
                term: 1,
                first: 1,
                end: 3,
            },
            Span {
                term: 2,
                first: 3,
                end: 4,
            },
            Span {
                term: 3,
                first: 4,
                end: 8,
            },
            Span {
                term: 4,
                first: 7,
                end: 10,
            },
        ];
        assert_eq!(search_window(&ranges, &terms, &["arc"], 0, 10), 1..6);
        assert_eq!(search_window(&ranges, &terms, &["arc", "é"], 0, 10), 4..6);
        assert_eq!(search_window(&ranges, &terms, &["arc"], 4, 10), 4..6);
        assert_eq!(search_window(&ranges, &terms, &["星"], 0, 10), 7..10);
        assert!(search_window(&ranges, &terms, &["arch", "星"], 0, 10).is_empty());
        assert!(search_window(&ranges, &terms, &["absent"], 0, 10).is_empty());
        assert!(search_window(&ranges, &terms, &["arc"], 8, 10).is_empty());
        assert_eq!(search_window(&[], &terms, &["absent"], 1, 10), 1..10);
        let common: Vec<Span> = (0..4097)
            .map(|_| Span {
                term: 1,
                first: 3,
                end: 5,
            })
            .collect();
        assert_eq!(search_window(&common, &terms, &["a"], 1, 10), 1..10);
    }
}
