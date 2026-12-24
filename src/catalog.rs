//! An immutable snapshot. The catalog keeps paths and a compact searchable
//! projection resident; the full tags and artwork are read on demand.
use crate::{
    codec::{base64, digest, sha256},
    extra,
    json::{self, object, Value as V},
    probe, room,
    storage::*,
    Result,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
const MAX_ART: usize = 8 << 20;
const MAX_ROW: usize = 4 << 20;
const MAGIC: &[u8] = b"MPXIDX02";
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
fn art(dir: &Path, bytes: &[u8]) -> Result<String> {
    image(bytes)?;
    let id = sha256(bytes);
    let p = dir.join("art").join(&id);
    match private_file(&p) {
        Ok(mut f) => {
            if f.metadata().map_err(|_| IO)?.len() != bytes.len() as u64
                || digest(&mut f).map_err(|_| IO)? != id
            {
                return Err(CHANGED);
            }
        }
        Err("missing") => store(&p, bytes)?,
        Err(e) => return Err(e),
    }
    Ok(id)
}
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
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
    out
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
        ("path", rel.into()),
        ("sig", sig.into()),
        ("folder", folder.into()),
        ("data", data),
        ("words", words.into()),
        ("tags", tags),
    ]))
}
fn frame(out: &mut File, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() || bytes.len() > MAX_ROW {
        return Err(BAD);
    }
    out.write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| out.write_all(sha256(bytes).as_bytes()))
        .and_then(|_| out.write_all(bytes))
        .map_err(|_| IO)
}
fn read_frame(f: &mut impl Read, hash: Option<&mut crate::codec::Sha256>) -> Result<Vec<u8>> {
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
    Ok(b)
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
    fn tokenize(&mut self, text: &str) -> Result<Box<[u32]>> {
        let mut tokens = Vec::new();
        for word in text.split_whitespace() {
            let idx = match self.terms.get(word) {
                Some(i) => *i,
                None => {
                    let idx = u32::try_from(self.words.len()).map_err(|_| BAD)?;
                    let label = self.label(word);
                    self.words.push(label.clone());
                    self.terms.insert(label, idx);
                    idx
                }
            };
            tokens.push(idx);
        }
        tokens.sort_unstable();
        tokens.dedup();
        Ok(tokens.into_boxed_slice())
    }
}
struct Row {
    seq: usize,
    offset: u64,
    id: String,
    rel: String,
    sig: String,
    folder: Arc<str>,
    words: Box<[u32]>,
    artist: Arc<str>,
    album_artist: Arc<str>,
    release: Arc<str>,
}
struct Index {
    facets: std::sync::OnceLock<Result<crate::organize::Organizer>>,
    file: File,
    stamp: String,
    generation: String,
    root: PathBuf,
    identity: String,
    rows: Vec<Row>,
    vocabulary: Vec<Arc<str>>,
    ids: HashMap<String, usize>,
    covers: HashSet<String>,
    absent: HashMap<String, (String, usize)>,
}
impl Index {
    fn read(dir: &Path) -> Result<Self> {
        let file = private_file(&dir.join("library.mpx"))?;
        let m = file.metadata().map_err(|_| IO)?;
        let mut f = BufReader::new(&file);
        let mut magic = [0; 8];
        f.read_exact(&mut magic).map_err(|_| IO)?;
        if magic != MAGIC && magic != *b"MPXIDX01" {
            return Err(IO);
        }
        let mut generation = crate::codec::Sha256::new();
        let header = parse(&read_frame(&mut f, Some(&mut generation))?)?;
        let root = PathBuf::from(string(&header, "root")?);
        let mut ids = HashMap::new();
        let mut rows = Vec::new();
        let mut vocab = Vocabulary::default();
        let mut covers = HashSet::new();
        let mut count = [0; 8];
        f.read_exact(&mut count).map_err(|_| IO)?;
        for _ in 0..u64::from_le_bytes(count) {
            let offset = f.stream_position().map_err(|_| IO)?;
            let item = parse(&read_frame(&mut f, Some(&mut generation))?)?;
            let data = item.get("data").ok_or(IO)?;
            let id = string(data, "id")?.to_owned();
            let seq = usize::try_from(number(data, "seq", None)?).map_err(|_| BAD)?;
            if !hex(&id, 32)
                || ids.insert(id.clone(), rows.len()).is_some()
                || seq == 0
                || seq > 9007199254740991
            {
                return Err(BAD);
            }
            if let Some(V::Str(h)) = data.get("cover") {
                if !hex(h, 64) {
                    return Err(BAD);
                }
                covers.insert(h.clone());
            }
            rows.push(Row {
                offset,
                id,
                rel: string(&item, "path")?.into(),
                sig: string(&item, "sig")?.into(),
                folder: vocab.label(string(&item, "folder")?),
                words: vocab.tokenize(string(&item, "words")?)?,
                artist: vocab.label(&string(data, "artist")?.to_lowercase()),
                album_artist: vocab.label(&string(data, "album_artist")?.to_lowercase()),
                release: vocab.label(string(data, "release")?),
                seq,
            });
        }
        rows.sort_unstable_by_key(|r| r.seq);
        let mut sequences = HashSet::new();
        for (index, r) in rows.iter().enumerate() {
            if !sequences.insert(r.seq) {
                return Err(BAD);
            }
            *ids.get_mut(&r.id).ok_or(BAD)? = index;
        }
        let mut absent = HashMap::new();
        if magic == MAGIC {
            f.read_exact(&mut count).map_err(|_| IO)?;
            for _ in 0..u64::from_le_bytes(count) {
                let tombstone = parse(&read_frame(&mut f, Some(&mut generation))?)?;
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
        if f.stream_position().map_err(|_| IO)? != m.len() {
            return Err(IO);
        }
        Ok(Self {
            facets: std::sync::OnceLock::new(),
            file,
            stamp: signature(&m),
            generation: generation.finish(),
            identity: string(&header, "identity")?.into(),
            root,
            rows,
            vocabulary: vocab.words,
            ids,
            covers,
            absent,
        })
    }
    fn organizer(&self) -> Result<&crate::organize::Organizer> {
        self.facets
            .get_or_init(|| {
                let mut facets = crate::organize::Organizer::new();
                for row in &self.rows {
                    let value = self.raw(row)?;
                    facets.add(
                        &row.id,
                        value.get("data").ok_or(IO)?,
                        value.get("tags").ok_or(IO)?,
                    )?;
                }
                Ok(facets)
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
        struct Cursor<'a>(&'a File, u64);
        impl Read for Cursor<'_> {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read_at(b, self.1)?;
                self.1 += n as u64;
                Ok(n)
            }
        }
        parse(&read_frame(&mut Cursor(&self.file, row.offset), None)?)
    }
    fn detail(&self, row: &Row) -> Result<V> {
        let entry = self.raw(row)?;
        let mut data = entry.get("data").ok_or(IO)?.clone();
        if let V::Object(d) = &mut data {
            d.insert("tags".into(), entry.get("tags").ok_or(IO)?.clone());
        }
        Ok(data)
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
        let generation = &self.generation;
        let q = fold(query);
        let mut items = Vec::new();
        let mut next = V::Null;
        let mut last = 0;
        for r in &self.rows[self.rows.partition_point(|r| r.seq <= after as usize)..] {
            if filter.is_some_and(|f| f != r.release.as_ref())
                || !q.split_whitespace().all(|word| {
                    r.words
                        .iter()
                        .any(|t| self.vocabulary[*t as usize].starts_with(word))
                })
            {
                continue;
            }
            if items.len() == limit {
                next = V::from(last);
                break;
            }
            let mut item = self.raw(r)?.get("data").ok_or(IO)?.clone();
            if string(&item, "sha256")?.is_empty() {
                let hash = cached(dir, string(&item, "version")?)?;
                if let (Some(sha), V::Object(ref mut fields)) = (hash, &mut item) {
                    fields.insert("sha256".into(), sha.into());
                }
            }
            if let V::Object(ref mut fields) = item {
                fields.insert("catalog_generation".into(), generation.as_str().into());
            }
            items.push(item);
            last = r.seq;
        }
        Ok(object([("items", V::Array(items)), ("next", next)]))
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
struct Scanner<'a> {
    dir: &'a Path,
    media: &'a Root,
    old: Option<&'a Index>,
    paths: HashMap<String, usize>,
    mapping: HashMap<String, Key>,
    absent: HashMap<String, (String, usize)>,
    high: usize,
    count: usize,
    skipped: usize,
    reused: usize,
    defer: bool,
}
fn stamp(f: &File) -> Result<String> {
    Ok(signature(&f.metadata().map_err(|_| IO)?))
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
    fn walk(&mut self, out: &mut File, rel: &Path, depth: usize) -> Result<()> {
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
                if f.metadata().map_err(|_| IO)?.len() <= MAX_ART as u64 {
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
            let m = self
                .media
                .path
                .join(&path)
                .symlink_metadata()
                .map_err(|_| IO)?;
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
            let sig = signature(&m);
            let rel = path.to_str().ok_or(BAD)?;
            let prior = self
                .old
                .and_then(|old| self.paths.remove(rel).map(|i| &old.rows[i]));
            let path_key = sha256(rel.as_bytes());
            // Keep a returning copy's identity until a valid frame is written.
            let returning = self.absent.get(&path_key).cloned();
            let seq = match (prior, returning.as_ref()) {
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
            let mut key = if let Some(row) = prior {
                let mut item = self.old.ok_or(IO)?.raw(row)?;
                let V::Object(ref mut t) = item else {
                    return Err(BAD);
                };
                let Some(V::Object(ref mut data)) = t.get_mut("data") else {
                    return Err(BAD);
                };
                let hash = data
                    .get("sha256")
                    .and_then(V::as_str)
                    .ok_or(BAD)?
                    .to_owned();
                let hash = if row.sig == sig && hash.is_empty() && !self.defer {
                    let prepared = cached(
                        self.dir,
                        data.get("version").and_then(V::as_str).ok_or(BAD)?,
                    )?
                    .unwrap_or_default();
                    data.insert("sha256".into(), prepared.clone().into());
                    prepared
                } else {
                    hash
                };
                if row.sig == sig
                    && row.folder.as_ref() == folder
                    && (self.defer || !hash.is_empty())
                {
                    data.insert("seq".into(), seq.into());
                    frame(out, item.stringify().as_bytes())?;
                    self.reused += 1;
                    self.count += 1;
                    continue;
                }
                Key {
                    id: row.id.clone(),
                    hash,
                    sig: row.sig.clone(),
                }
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
                if !self.defer && key.hash.is_empty() {
                    f.rewind().map_err(|_| IO)?;
                    key.hash = digest(f).map_err(|_| IO)?;
                }
                Ok(meta)
            });
            let mut info = match info {
                Ok(t) => t,
                Err("invalid") if prior.is_none() && key.sig.is_empty() => {
                    self.skipped += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let cover = if let Some(bytes) = info.art.take() {
                Some(art(self.dir, &bytes)?)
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
            self.walk(out, &dir, depth + 1)?
        }
        Ok(())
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
pub fn scan(dir: &Path, source: &Path, defer: bool) -> Result<usize> {
    if !dir.is_absolute() || dir.canonicalize().map_err(|_| IO)? != dir || dir.starts_with(source) {
        return Err(BAD);
    }
    let media = Root::bind(source, None)?;
    let artdir = dir.join("art");
    subdir(&artdir)?;
    subdir(&dir.join("verified"))?;
    let _guard = lock(&artdir)?;
    if let Some(count) = crate::runtime::resume_catalog(dir, source)? {
        if defer {
            return Ok(count);
        }
        // A recovered first start may contain only deferred digests.
        // Finish the full scan requested by the operator after recovery.
    }
    let old = match Index::read(dir) {
        Ok(i) => Some(i),
        Err("missing") => None,
        Err(e) => return Err(e),
    };
    let mut scanner = Scanner {
        dir,
        media: &media,
        old: old.as_ref(),
        paths: HashMap::new(),
        mapping: HashMap::new(),
        high: 0,
        absent: HashMap::new(),
        count: 0,
        reused: 0,
        skipped: 0,
        defer,
    };
    let mut state = None;
    if let Some(i) = old.as_ref() {
        if i.root != source || i.identity != media.id {
            return Err(CHANGED);
        }
        scanner.high = i
            .rows
            .iter()
            .map(|r| r.seq)
            .chain(i.absent.values().map(|v| v.1))
            .max()
            .unwrap_or(0);
        scanner.absent.clone_from(&i.absent);
        scanner
            .paths
            .extend(i.rows.iter().enumerate().map(|(n, r)| (r.rel.clone(), n)));
    } else {
        state = migration(dir, &media, &mut scanner)?
    }
    let header = object([
        ("identity", media.id.clone().into()),
        ("root", source.to_str().ok_or(BAD)?.into()),
    ]);
    crate::runtime::publish_catalog(dir, source, state.as_ref(), |out| {
        out.write_all(MAGIC).map_err(|_| IO)?;
        frame(out, header.stringify().as_bytes())?;
        let pos = out.stream_position().map_err(|_| IO)?;
        out.write_all(&[0; 8]).map_err(|_| IO)?;
        scanner.walk(out, Path::new(""), 0)?;
        if !scanner.mapping.is_empty()
            || scanner.count == 0 && (!scanner.paths.is_empty() || scanner.skipped > 0)
        {
            return Err(CHANGED);
        }
        Root::bind(source, Some(&media.id))?;
        // Retain only a hashed relative path, the stable ID and the cursor
        // for disconnected recordings. A later return revives saved references.
        if let Some(old) = old.as_ref() {
            for (path, i) in &scanner.paths {
                check_missing(&media, Path::new(path))?;
                let r = &old.rows[*i];
                scanner
                    .absent
                    .insert(sha256(path.as_bytes()), (r.id.clone(), r.seq));
            }
        }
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
        Ok(())
    })?;
    eprintln!(
        "{{\"event\":\"catalog_published\",\"catalog_count\":{},\"unchanged\":{},\"skipped\":{}}}",
        scanner.count, scanner.reused, scanner.skipped
    );
    Ok(scanner.count)
}

pub struct Engine {
    dir: PathBuf,
    current: Mutex<Arc<Index>>,
    loading: Mutex<()>,
}
impl Engine {
    pub fn open(dir: &Path) -> Result<Self> {
        let index = Index::read(dir)?;
        Ok(Self {
            dir: dir.into(),
            current: Mutex::new(Arc::new(index)),
            loading: Mutex::new(()),
        })
    }
    fn index(&self) -> Result<Arc<Index>> {
        self.active(false)
    }
    fn active(&self, playback: bool) -> Result<Arc<Index>> {
        let stamp = || {
            Ok::<_, &'static str>(signature(
                &self
                    .dir
                    .join("library.mpx")
                    .symlink_metadata()
                    .map_err(|_| IO)?,
            ))
        };
        let current = || self.current.lock().map(|i| Arc::clone(&*i)).map_err(|_| IO);
        let active = current()?;
        if stamp()? == active.stamp {
            return Ok(active);
        }
        // Only one reader builds the next generation. While it is loading,
        // transport and verified byte reads may use the last complete snapshot.
        let _gate = match self.loading.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::WouldBlock) if playback => return Ok(active),
            Err(std::sync::TryLockError::WouldBlock) => self.loading.lock().map_err(|_| IO)?,
            Err(_) => return Err(IO),
        };
        drop(active);
        let old = current()?;
        if stamp()? == old.stamp {
            return Ok(old);
        }
        let next = Arc::new(Index::read(&self.dir)?);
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
    fn checksum(&self, idx: &Index, row: &Row, prepare: bool) -> Result<String> {
        let value = idx.raw(row)?.get("data").ok_or(IO)?.clone();
        let hash = string(&value, "sha256")?;
        if !hash.is_empty() {
            return Ok(hash.to_owned());
        }
        let key = string(&value, "version")?;
        if !hex(key, 64) {
            return Err(BAD);
        }
        let path = self.dir.join("verified").join(key);
        if let Some(value) = cached(&self.dir, key)? {
            return Ok(value);
        }
        if !prepare {
            return Ok(String::new());
        }
        let h = idx
            .media()?
            .snapshot(row.rel.as_ref(), &row.sig, |f| digest(f).map_err(|_| IO))?;
        store(&path, h.as_bytes())?;
        Ok(h)
    }
    pub fn request(&self, req: &V) -> Result<V> {
        let op = string(req, "op")?;
        let index = self.active(matches!(op, "control" | "state" | "read"))?;
        let row = || index.entry(string(req, "track")?);
        match op {
            "state" | "control" => room::request(&self.dir, req, |id| index.ids.contains_key(id)),
            "search" => index.search(&self.dir, req),
            "organize" => {
                let organizer = index.organizer()?;
                if signature(
                    &self
                        .dir
                        .join("library.mpx")
                        .symlink_metadata()
                        .map_err(|_| IO)?,
                ) != index.stamp
                {
                    return Err(CHANGED);
                }
                let mut reply = organizer.request(&self.dir, req)?;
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
                let mut data = index.detail(r)?;
                if let V::Object(ref mut d) = data {
                    // A failed overlay or a collection beyond the facet
                    // budget must never prevent an original from playing.
                    match self.dir.join("organize.mpx").try_exists() {
                        Ok(false) => {}
                        present => {
                            let tags = d.get("tags").ok_or(IO)?;
                            let merged = present
                                .map_err(|_| IO)
                                .and_then(|_| index.organizer())
                                .and_then(|org| org.tags(&self.dir, &r.id, tags));
                            match merged {
                                Ok(tags) => {
                                    d.insert("tags".into(), tags);
                                }
                                Err(_) => {
                                    d.insert("source_tags_only".into(), true.into());
                                }
                            }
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
                let mut error = None;
                let tracks = index
                    .rows
                    .iter()
                    .filter(|r| r.artist.as_ref() == target || r.album_artist.as_ref() == target)
                    .filter_map(|r| match index.detail(r) {
                        Ok(v) => Some(v),
                        Err(e) => {
                            error = Some(e);
                            None
                        }
                    });
                let info = extra::artist(name, tracks)?;
                if let Some(e) = error {
                    return Err(e);
                }
                Ok(info)
            }
            "lyrics" => {
                let r = row()?;
                extra::lyrics(index.raw(r)?.get("tags").ok_or(IO)?, || {
                    let media = index.media()?;
                    media.snapshot(r.rel.as_ref(), &r.sig, |_| {
                        for ext in ["lrc", "LRC"] {
                            let p = Path::new(&r.rel).with_extension(ext);
                            let f = match media.access(&p) {
                                Ok(f) => f,
                                Err("missing") => continue,
                                Err(e) => return Err(e),
                            };
                            let bytes =
                                media.snapshot(&p, &stamp(&f)?, |f| small(f, 256 * 1024))?;
                            if !bytes.is_empty() {
                                return Ok(Some(bytes));
                            }
                        }
                        Ok(None)
                    })
                })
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
            "read" => {
                let r = row()?;
                let t = index.raw(r)?.get("data").ok_or(IO)?.clone();
                let size = number(&t, "size", None)?;
                let offset = number(req, "offset", None)?;
                let count = number(req, "count", None)?;
                if !(1..=1048576).contains(&count) {
                    return Err(BAD);
                }
                if offset >= size {
                    return Err("range");
                }
                let hash = self.checksum(&index, r, false)?;
                if hash.is_empty() || hash != string(req, "sha256")? {
                    return Err(CHANGED);
                }
                let bytes = index.media()?.snapshot(r.rel.as_ref(), &r.sig, |f| {
                    let mut buf = vec![0; count.min(size - offset) as usize];
                    f.read_exact_at(&mut buf, offset).map_err(|_| IO)?;
                    Ok(buf)
                })?;
                Ok(object([
                    ("mime", string(&t, "mime")?.into()),
                    ("data", base64(&bytes).into()),
                    ("sha256", hash.into()),
                    ("size", size.into()),
                ]))
            }
            _ => Err(BAD),
        }
    }
}
