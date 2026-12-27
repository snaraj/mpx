//! Read-only metadata operations. Links are returned as text, never resolved.
use crate::catalog::{string, Engine};
use crate::json::{object, Value};
use crate::{storage, Result};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::Ipv6Addr;
use std::path::Path;
use std::rc::Rc;

pub(crate) const MAX_LYRICS: usize = 256 * 1024;
// Exact distinct counts on an unordered stream need one key per release.
const MAX_RELEASES: usize = 1 << 20;

fn space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn tag_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len().min(24));
    let mut separated = false;
    let mut language = false;
    for c in key.chars().flat_map(char::to_lowercase) {
        match c {
            '-' | '_' | ' ' => {
                language = !separated && c != ' ' && out == "lyrics";
                separated = true;
            }
            // Full case folds into ASCII that differ from simple lowercase.
            'ſ' => out.push('s'),
            'ß' => out.push_str("ss"),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            _ => out.push(c),
        }
        if out.len() > 24 {
            break; // Longer normalized keys cannot match a supported field.
        }
    }
    // FFprobe can append a three-letter language to an ID3 lyrics key.
    // "lyrics_url" is a reference and must never be treated as the text.
    if language
        && out.strip_prefix("lyrics").is_some_and(|suffix| {
            suffix.len() == 3 && suffix != "url" && suffix.bytes().all(|b| b.is_ascii_lowercase())
        })
    {
        out.truncate(6);
    }
    out
}

fn fields(tags: &Value) -> impl Iterator<Item = (String, &[Value])> {
    let map = match tags {
        Value::Object(map) => Some(map),
        _ => None,
    };
    map.into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((tag_key(k), v.as_array()?)))
}

fn strings(values: &[Value]) -> impl Iterator<Item = &str> {
    values
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.trim_matches(space).is_empty())
}

fn decode_sidecar(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_LYRICS {
        return None;
    }
    let text = match bytes {
        [0xff, 0xfe, data @ ..] | [0xfe, 0xff, data @ ..] => {
            if data.len() % 2 != 0 {
                return None;
            }
            let decode = if bytes[0] == 0xff {
                u16::from_le_bytes
            } else {
                u16::from_be_bytes
            };
            let units = data.chunks_exact(2).map(|pair| decode([pair[0], pair[1]]));
            char::decode_utf16(units)
                .collect::<std::result::Result<String, _>>()
                .ok()?
        }
        _ => std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .ok()?
            .to_owned(),
    };
    (!text.contains('\0') && !text.trim_matches(space).is_empty()).then_some(text)
}

// Recognize the line markers understood by Explore. Preserve the original
// text (including headers, offsets, inline timing and translations) verbatim.
fn timestamp(stamp: &str) -> bool {
    let Some((minutes, rest)) = stamp.split_once(':') else {
        return false;
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (sec, fraction) = rest
        .split_once(['.', ':'])
        .map_or((rest, None), |(s, f)| (s, Some(f)));
    (1..=5).contains(&minutes.len())
        && digits(minutes)
        && sec.len() == 2
        && digits(sec)
        && sec < "60"
        && fraction.is_none_or(|f| (1..=3).contains(&f.len()) && digits(f))
}

fn timed(text: &str) -> bool {
    let mut cue = false;
    for raw in text.split(['\n', '\r']) {
        let mut line = raw.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        if let Some((key, _)) = line.strip_prefix('[').and_then(|s| s.split_once(':')) {
            if line.ends_with(']')
                && matches!(
                    key.to_ascii_lowercase().as_str(),
                    "ar" | "al" | "ti" | "au" | "by" | "re" | "ve" | "length" | "offset" | "la"
                )
            {
                continue;
            }
        }
        // Repeated line starts and enhanced word markers contain no text.
        // A blank cue can precede the first nonempty lyric line.
        while let Some((stamp, rest)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) {
            if !timestamp(stamp) {
                break;
            }
            cue = true;
            line = rest.trim_start();
        }
        if !cue {
            return false;
        }
        while let Some((stamp, rest)) = line.strip_prefix('<').and_then(|s| s.split_once('>')) {
            if !timestamp(stamp) {
                break;
            }
            line = rest.trim_start();
        }
        if !line.is_empty() {
            return true;
        }
    }
    false
}

// Only a successful read can yield unusable text. A failed snapshot or
// bounded read must stop the search before trying another name.
pub fn sidecar(mut read: impl FnMut(&str) -> Result<Option<Vec<u8>>>) -> Result<Option<String>> {
    for ext in ["lrc", "LRC"] {
        if let Some(text) = read(ext)?.as_deref().and_then(decode_sidecar) {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

pub fn lyrics(
    tags: &Value,
    prefer_timed: bool,
    sidecar: impl FnOnce() -> Result<Option<String>>,
) -> Result<Value> {
    let reply =
        |text: &str, source: &str| object([("text", text.into()), ("source", source.into())]);
    let mut plain = None;
    for (key, values) in fields(tags) {
        if matches!(
            key.as_str(),
            "lyrics"
                | "uslt"
                | "unsyncedlyrics"
                | "unsynchronizedlyrics"
                | "unsynchronisedlyrics"
                | "syncedlyrics"
                | "synchronizedlyrics"
                | "synchronisedlyrics"
                | "lrc"
                | "©lyr"
        ) {
            for text in strings(values).filter(|s| s.len() <= MAX_LYRICS && !s.contains('\0')) {
                if !prefer_timed || timed(text) {
                    return Ok(reply(text, "embedded"));
                }
                plain.get_or_insert(text);
            }
        }
    }
    // Only consult the sibling when requested or when no embedded text
    // exists. A missing or unreadable optional file cannot hide local tags.
    let side = match sidecar() {
        Ok(text) => text,
        Err(_) if plain.is_some() => None,
        Err(e) => return Err(e),
    };
    if let Some(text) = side.filter(|s| plain.is_none() || timed(s)) {
        return Ok(reply(&text, "sidecar"));
    }
    Ok(plain.map_or_else(|| reply("", "none"), |s| reply(s, "embedded")))
}

// Album-scoped text may be present on only one copy in a release. Keep
// comments, biographies and track descriptions private to their own fields.
pub fn album_notes(tags: &Value, out: &mut Vec<Value>) {
    for (key, values) in fields(tags) {
        if !matches!(
            key.as_str(),
            "albumdescription"
                | "albumnotes"
                | "linernotes"
                | "albumreview"
                | "albumcomment"
                | "releasenotes"
        ) {
            continue;
        }
        for raw in strings(values) {
            if out.len() == 4 {
                return;
            }
            let text = raw.trim();
            if text.len() <= 8192
                && !text.contains('\0')
                && !out.iter().any(|s| s.as_str() == Some(text))
            {
                out.push(text.into());
            }
        }
    }
}

fn ip_literal(host: &str) -> bool {
    if let Some(future) = host.strip_prefix('v') {
        return future.split_once('.').is_some_and(|(version, address)| {
            !version.is_empty()
                && version.bytes().all(|c| c.is_ascii_hexdigit())
                && !address.is_empty()
        });
    }
    let address = match host.split_once('%') {
        Some((ip, scope)) if !scope.is_empty() && !scope.contains('%') => ip,
        Some(_) => return false,
        None => host,
    };
    address.parse::<Ipv6Addr>().is_ok()
}

fn web_link(value: &str) -> bool {
    if value.chars().nth(2048).is_some()
        || value
            .chars()
            .any(|c| space(c) || c.is_ascii_control() || c == '\\')
    {
        return false;
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Exclude credentials and characters that normalize to URL delimiters.
    if authority.contains([
        '@', '／', '＃', '？', '＠', '：', '﹟', '﹖', '﹫', '﹕', '︓', '︖', '⁇', '⁈', '⁉', '℀',
        '℁', '℅', '℆', '⩴',
    ]) {
        return false;
    }
    let port = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, tail)) = bracketed.split_once(']') else {
            return false;
        };
        if host.contains('[') || !ip_literal(host) {
            return false;
        }
        if tail.is_empty() {
            return true;
        }
        let Some(port) = tail.strip_prefix(':') else {
            return false;
        };
        port
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        if host.is_empty() || host.contains(['[', ']']) {
            return false;
        }
        port
    };
    port.is_empty()
        || (port.bytes().all(|b| b.is_ascii_digit()) && matches!(port.parse::<u16>(), Ok(1..)))
}

// The old release index ordered ties by rowid (seq). The final two fields
// break ties by input row and then by tag value within that row.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    release: Rc<str>,
    disc: u64,
    track: u64,
    seq: u64,
    row: usize,
    tag: usize,
}

// Retain only the earliest N distinct values in index order. A duplicate in
// an earlier record moves forward and can never displace a different value.
#[derive(Default)]
struct First<const N: usize>(Vec<(Position, String)>);

impl<const N: usize> First<N> {
    fn add(&mut self, at: &Position, value: &str) {
        if self.0.len() == N && self.0.last().is_some_and(|(p, _)| p <= at) {
            return;
        }
        if let Some(index) = self.0.iter().position(|(_, v)| v == value) {
            if &self.0[index].0 <= at {
                return;
            }
            self.0.remove(index);
        }
        let index = self.0.partition_point(|(p, _)| p < at);
        self.0.insert(index, (at.clone(), value.to_owned()));
        self.0.truncate(N);
    }

    fn sorted(self) -> Value {
        let mut values: Vec<_> = self.0.into_iter().map(|(_, v)| v).collect();
        values.sort_unstable();
        Value::Array(values.into_iter().map(Value::from).collect())
    }
}

pub(crate) fn same_credit(key: &str, role: &str) -> bool {
    credit(role).is_some_and(|expected| {
        credit(&credit_key(key)) == Some(expected) || credit(&tag_key(key)) == Some(expected)
    })
}

// Match the display spelling in explore.js even for keys that the editor
// cannot normalize, e.g. Pro:ducer. Keep lyrics language handling separate.
fn credit_key(key: &str) -> String {
    key.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '.' | ':' | '-' | '\u{feff}'))
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn labeled_credit<'a>(
    key: &str,
    role: &str,
    mut values: impl Iterator<Item = &'a str>,
) -> bool {
    credit_key(key) == "credits"
        && values.any(|s| {
            let trim = |c: char| c.is_whitespace() || c == '\u{feff}';
            let s = s.trim_matches(trim);
            let Some((label, name)) = s.split_once(['—', '–', ':', '-']) else {
                return false;
            };
            !name.trim_matches(trim).is_empty()
                && label.trim_matches(trim).eq_ignore_ascii_case(role)
        })
}

pub(crate) fn source_credit(tags: &Value, role: &str) -> Result<bool> {
    let Value::Object(fields) = tags else {
        return Err("invalid");
    };
    Ok(fields.iter().any(|(key, values)| {
        same_credit(key, role)
            || labeled_credit(
                key,
                role,
                values
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
    }))
}

fn credit(key: &str) -> Option<&'static str> {
    Some(match key {
        "songwriter" | "songwriters" => "Songwriter",
        "producer" | "producers" => "Producer",
        "vocalist" | "vocalists" | "vocals" => "Vocalist",
        "composer" | "composers" => "Composer",
        "lyricist" | "lyricists" => "Lyricist",
        "writer" | "writers" => "Writer",
        "performer" | "performers" => "Performer",
        "conductor" | "conductors" => "Conductor",
        "engineer" | "engineers" => "Engineer",
        "arranger" | "arrangers" => "Arranger",
        "remixer" | "remixers" => "Remixer",
        _ => return None,
    })
}

fn biography(key: &str) -> bool {
    matches!(key, "artistbio" | "artistbiography" | "biography" | "bio")
}

fn artist_note(key: &str, value: &str) -> bool {
    matches!(key, "artistnotes" | "artistdescription" | "artistcomment")
        && value.len() <= 8192
        && !value.contains('\0')
}

pub fn artist(name: &str, records: impl Iterator<Item = Value>) -> Result<Value> {
    if name.chars().nth(1024).is_some() || name.contains('\0') {
        return Err("invalid");
    }
    let name = name.trim_matches(space);
    if name.is_empty() {
        return Err("invalid");
    }
    let mut tracks = 0usize;
    let mut releases = HashSet::<Rc<str>>::new();
    let mut years = BTreeSet::new();
    let mut genres = First::<64>::default();
    let mut labels = First::<64>::default();
    let mut credits = First::<64>::default();
    let mut links = First::<16>::default();
    let mut notes = First::<4>::default();
    let mut aliases = First::<16>::default();
    let mut origins = First::<16>::default();
    let mut bio: Option<(Position, String)> = None;

    for record in records {
        // Count distinct release keys without retaining the detail records.
        let release = record
            .get("release")
            .and_then(Value::as_str)
            .ok_or("invalid")?;
        if release.len() > 64 {
            return Err("invalid");
        }
        let release = match releases.get(release) {
            Some(key) => Rc::clone(key),
            None => {
                if releases.len() >= MAX_RELEASES {
                    return Err("range");
                }
                let key: Rc<str> = release.into();
                releases.try_reserve(1).map_err(|_| "unavailable")?;
                releases.insert(Rc::clone(&key));
                key
            }
        };
        let number = |key| record.get(key).and_then(Value::as_u64).unwrap_or(0);
        let mut at = Position {
            release,
            disc: number("disc_no"),
            track: number("track_no"),
            seq: number("seq"),
            row: tracks,
            tag: 0,
        };
        tracks = tracks.checked_add(1).ok_or("range")?;
        if let Some(year) = record.get("year").and_then(Value::as_str) {
            if year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()) {
                years.insert(year.to_owned());
            }
        }
        let Some(tags) = record.get("tags") else {
            continue;
        };
        for (key, values) in fields(tags) {
            for raw in strings(values) {
                at.tag += 1;
                let value = raw.trim_matches(space);
                match key.as_str() {
                    key if biography(key) => {
                        if bio.as_ref().is_none_or(|(p, _)| &at < p) {
                            bio = Some((at.clone(), value.chars().take(8192).collect()));
                        }
                    }
                    key if artist_note(key, value) => {
                        notes.add(&at, value);
                    }
                    "artisturl" | "artistwebsite" | "website" | "url" | "woar" | "www" => {
                        if web_link(value) {
                            links.add(&at, value);
                        }
                    }
                    _ if value.chars().nth(256).is_some() => {}
                    "artistalias" | "artistaliases" | "artistaka" => aliases.add(&at, value),
                    "artistcountry" | "artistorigin" | "artistlocation" => origins.add(&at, value),
                    "genre" => genres.add(&at, value),
                    "label" | "recordlabel" | "organization" | "publisher" => {
                        labels.add(&at, value)
                    }
                    "credits" => credits.add(&at, value),
                    role => {
                        if let Some(title) = credit(role) {
                            credits.add(&at, &format!("{title} — {value}"));
                        }
                    }
                }
            }
        }
    }
    let mut result = object([
        ("name", name.into()),
        ("tracks", tracks.into()),
        ("releases", releases.len().into()),
        (
            "years",
            Value::Array(years.into_iter().map(Value::from).collect()),
        ),
        ("genres", genres.sorted()),
        ("labels", labels.sorted()),
        ("credits", credits.sorted()),
        ("bio", bio.map(|(_, text)| text).unwrap_or_default().into()),
        ("links", links.sorted()),
    ]);
    if let Value::Object(fields) = &mut result {
        for (name, values) in [
            ("artist_notes", notes.sorted()),
            ("aliases", aliases.sorted()),
            ("origins", origins.sorted()),
        ] {
            if values.as_array().is_some_and(|a| !a.is_empty()) {
                fields.insert(name.into(), values);
            }
        }
    }
    Ok(result)
}

// The engine can reload snapshots between requests. Pin both files even for
// metadata-only edits that leave the search labels and row count unchanged.
fn coverage_stamp(dir: &Path) -> Result<(String, Option<String>)> {
    match dir.join(".mpx-bootstrap").symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(storage::CHANGED),
    }
    let stamp = |name: &str| {
        let file = storage::private_file(&dir.join(name))?;
        Ok(storage::signature(
            &file.metadata().map_err(|_| storage::IO)?,
        ))
    };
    let edits = match stamp("organize.mpx") {
        Err("missing") => None,
        other => Some(other?),
    };
    Ok((stamp("library.mpx")?, edits))
}

#[derive(Default)]
struct Coverage {
    tracks: usize,
    covers: usize,
    songwriters: usize,
    producers: usize,
    embedded: usize,
    sidecar: usize,
    embedded_timed: usize,
    sidecar_timed: usize,
    missing_title: usize,
    missing_artist: usize,
    missing_album: usize,
    releases: HashMap<String, bool>,
    artists: HashMap<String, bool>,
    key_bytes: usize,
}

pub(crate) fn validate_coverage_tags(tags: &Value) -> Result<()> {
    match tags {
        Value::Null => {}
        Value::Object(map) => {
            for values in map.values() {
                let values = values.as_array().ok_or(storage::IO)?;
                if values.iter().any(|v| v.as_str().is_none()) {
                    return Err(storage::IO);
                }
            }
        }
        _ => return Err(storage::IO),
    }
    Ok(())
}

impl Coverage {
    fn mark(
        map: &mut HashMap<String, bool>,
        bytes: &mut usize,
        key: &str,
        found: bool,
    ) -> Result<()> {
        if let Some(flag) = map.get_mut(key) {
            *flag |= found;
        } else {
            *bytes = bytes.checked_add(key.len()).ok_or("range")?;
            if map.len() >= MAX_RELEASES || *bytes > 64 << 20 {
                return Err("range");
            }
            map.try_reserve(1).map_err(|_| storage::IO)?;
            map.insert(key.to_owned(), found);
        }
        Ok(())
    }

    fn add(&mut self, detail: &Value, lyrics: &Value) -> Result<()> {
        let tags = detail.get("tags").ok_or(storage::IO)?;
        validate_coverage_tags(tags)?;
        // Summary labels may come from a file name, parent folder or another tag.
        let missing = |key| {
            !tags
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|a| strings(a).next().is_some())
        };
        self.missing_title += missing("title") as usize;
        self.missing_artist += missing("artist") as usize;
        self.missing_album += missing("album") as usize;
        self.covers += match detail.get("cover") {
            Some(Value::Str(_)) => 1,
            Some(Value::Null) => 0,
            _ => return Err(storage::IO),
        };
        let mut notes = Vec::new();
        album_notes(tags, &mut notes);
        let release = string(detail, "release")?;
        if release.is_empty() || release.len() > 64 {
            return Err(storage::IO);
        }
        Self::mark(
            &mut self.releases,
            &mut self.key_bytes,
            release,
            !notes.is_empty(),
        )?;
        let artist = string(detail, "album_artist")?.trim().to_lowercase();
        // Count explicit roles once per copy, independent of the artist page cap.
        let (mut songwriter, mut producer, mut info) = (false, false, false);
        for (key, values) in fields(tags) {
            match credit(&key) {
                Some("Songwriter") => songwriter |= strings(values).next().is_some(),
                Some("Producer") => producer |= strings(values).next().is_some(),
                _ if !info => {
                    info = strings(values)
                        .any(|v| biography(&key) || artist_note(&key, v.trim_matches(space)));
                }
                _ => {}
            }
        }
        self.songwriters += songwriter as usize;
        self.producers += producer as usize;
        if !artist.is_empty() {
            Self::mark(&mut self.artists, &mut self.key_bytes, &artist, info)?;
        }
        let text = string(lyrics, "text")?;
        match string(lyrics, "source")? {
            "embedded" => {
                self.embedded += 1;
                self.embedded_timed += timed(text) as usize;
            }
            "sidecar" => {
                self.sidecar += 1;
                self.sidecar_timed += timed(text) as usize;
            }
            "none" if text.is_empty() => {}
            _ => return Err(storage::IO),
        }
        self.tracks += 1;
        Ok(())
    }

    fn counts(self) -> Value {
        let noted = self.releases.values().filter(|&&v| v).count();
        let described = self.artists.values().filter(|&&v| v).count();
        let any = self.embedded + self.sidecar;
        object([
            ("tracks", self.tracks.into()),
            ("releases", self.releases.len().into()),
            ("cover_references", self.covers.into()),
            ("tracks_with_songwriter", self.songwriters.into()),
            ("tracks_with_producer", self.producers.into()),
            ("lyrics_any", any.into()),
            ("lyrics_none", (self.tracks - any).into()),
            ("lyrics_embedded", self.embedded.into()),
            ("lyrics_sidecar", self.sidecar.into()),
            (
                "lyrics_timed",
                (self.embedded_timed + self.sidecar_timed).into(),
            ),
            ("lyrics_embedded_timed", self.embedded_timed.into()),
            ("lyrics_sidecar_timed", self.sidecar_timed.into()),
            ("missing_title_tag", self.missing_title.into()),
            ("missing_artist_tag", self.missing_artist.into()),
            ("missing_album_tag", self.missing_album.into()),
            ("releases_with_album_notes", noted.into()),
            ("album_artists", self.artists.len().into()),
            ("album_artists_with_bio_or_notes", described.into()),
            (
                "album_artists_without_bio_or_notes",
                (self.artists.len() - described).into(),
            ),
        ])
    }
}

/// Local CLI only. Do not prepare audio, request contextual siblings, build
/// facets or emit any result before checking the entire traversal.
pub fn coverage(path: &Path) -> Result<Value> {
    let dir = path.canonicalize().map_err(|_| storage::IO)?;
    let stamp = coverage_stamp(&dir)?;
    let engine = Engine::open(&dir)?;
    let mut totals = Coverage::default();
    let expected = engine.visit_coverage(|detail, lyrics| totals.add(detail, lyrics))?;
    if totals.tracks != expected || coverage_stamp(&dir)? != stamp {
        return Err(storage::CHANGED);
    }
    Ok(totals.counts())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Library(std::path::PathBuf);

    impl Library {
        fn new() -> Self {
            use std::os::unix::fs::DirBuilderExt;
            let path =
                std::env::temp_dir().join(format!("mpx-coverage-{}", storage::nonce().unwrap()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap();
            let root = path.canonicalize().unwrap();
            storage::subdir(&root.join("source")).unwrap();
            storage::subdir(&root.join("index")).unwrap();
            Self(root)
        }
    }

    impl Drop for Library {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn coverage_counts_only_and_does_not_prepare_deferred_tracks() {
        use crate::catalog_tests::flac;
        use std::fs;
        let library = Library::new();
        let dir = library.0.join("index");
        let media = library.0.join("source");
        for i in 0..34 {
            let mut tags = vec![
                "ALBUM=Private",
                "ARTIST=Credit",
                "ALBUMARTIST=Group",
                "TITLE=Song",
            ];
            match i {
                0 => tags.push("LYRICS=[00:02.00]Cue"),
                1 => tags.push("LYRICS=Plain"),
                2 => tags.push("LYRICS=[ar:Credit]\nUntimed"),
                32 | 33 => tags.extend(["LINER_NOTES=Text", "ARTIST_BIO=Story"]),
                _ => {}
            }
            fs::write(media.join(format!("{i:02}.flac")), flac(&tags, i < 2)).unwrap();
        }
        fs::write(media.join("01.lrc"), "[00:01]Sibling").unwrap();
        fs::write(media.join("03.LRC"), "Plain").unwrap();
        fs::write(
            media.join("inferred.flac"),
            flac(&["PERFORMER=Other", "COMMENT=Text"], false),
        )
        .unwrap();
        assert_eq!(crate::catalog::scan(&dir, &media, true), Ok(35));
        let before = coverage_stamp(&dir).unwrap();
        let expected = crate::json::parse(
            r#"{
            "tracks":35,"releases":2,"cover_references":2,
            "tracks_with_songwriter":0,"tracks_with_producer":0,
            "lyrics_any":4,"lyrics_none":31,"lyrics_embedded":2,"lyrics_sidecar":2,
            "lyrics_timed":2,"lyrics_embedded_timed":1,"lyrics_sidecar_timed":1,
            "missing_title_tag":1,"missing_artist_tag":1,"missing_album_tag":1,
            "releases_with_album_notes":1,"album_artists":2,
            "album_artists_with_bio_or_notes":1,"album_artists_without_bio_or_notes":1
        }"#,
        )
        .unwrap();
        assert_eq!(coverage(&dir), Ok(expected));
        assert_eq!(coverage_stamp(&dir).unwrap(), before);
        assert!(fs::read_dir(dir.join("verified")).unwrap().next().is_none());
        fs::remove_file(media.join("inferred.flac")).unwrap();
        assert!(coverage(&dir).is_err());
    }

    #[test]
    fn coverage_pins_one_overlay_across_an_intervening_edit_and_removal() {
        let library = Library::new();
        let dir = library.0.join("index");
        let media = library.0.join("source");
        for i in 0..3 {
            std::fs::write(
                media.join(format!("{i}.flac")),
                crate::catalog_tests::flac(&["ARTIST=Group"], false),
            )
            .unwrap();
        }
        crate::catalog::scan(&dir, &media, true).unwrap();
        let reader = Engine::open(&dir).unwrap();
        let writer = Engine::open(&dir).unwrap();
        let preview = writer
            .request(&object([
                ("op", "organize".into()),
                ("field", "title".into()),
            ]))
            .unwrap();
        let mut totals = Coverage::default();
        let before = coverage_stamp(&dir).unwrap();
        let count = reader
            .visit_coverage(|detail, lyrics| {
                totals.add(detail, lyrics)?;
                if totals.tracks == 1 {
                    let edit = object([
                        ("field", "title".into()),
                        ("mode", "set".into()),
                        ("values", list(&["Replacement"])),
                        ("revision", preview.get("revision").unwrap().clone()),
                        ("total", 3usize.into()),
                    ]);
                    writer.request(&object([
                        ("op", "organize".into()),
                        ("field", "title".into()),
                        ("edit", edit),
                    ]))?;
                    assert_eq!(
                        coverage(&dir)?.get("missing_title_tag"),
                        Some(&0usize.into())
                    );
                } else if totals.tracks == 2 {
                    std::fs::remove_file(dir.join("organize.mpx")).unwrap();
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(totals.missing_title, 3);
        assert_eq!(before, coverage_stamp(&dir).unwrap());
    }

    #[test]
    fn coverage_distinguishes_empty_catalog_from_missing_or_unreadable_state() {
        let library = Library::new();
        let dir = library.0.join("index");
        assert!(coverage(&dir).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(
            crate::catalog::scan(&dir, &library.0.join("source"), true),
            Ok(0)
        );
        assert_eq!(coverage(&dir), Ok(Coverage::default().counts()));
        storage::store(&dir.join("organize.mpx"), b"bad edits").unwrap();
        assert!(coverage(&dir).is_err());
    }

    #[test]
    fn coverage_respects_edits_and_rejects_partial_or_damaged_state() {
        let library = Library::new();
        let dir = library.0.join("index");
        let media = library.0.join("source");
        let data = crate::catalog_tests::flac(&["ARTIST_NOTES=Text", "ARTIST=Group"], false);
        std::fs::write(media.join("name.flac"), data).unwrap();
        assert_eq!(crate::catalog::scan(&dir, &media, true), Ok(1));
        let initial = coverage(&dir).unwrap();
        assert_eq!(initial.get("missing_title_tag"), Some(&1usize.into()));
        assert_eq!(
            initial.get("album_artists_with_bio_or_notes"),
            Some(&1usize.into())
        );

        let engine = Engine::open(&dir).unwrap();
        let preview = engine
            .request(&object([
                ("op", "organize".into()),
                ("field", "title".into()),
            ]))
            .unwrap();
        let edit = object([
            ("field", "title".into()),
            ("mode", "set".into()),
            ("values", list(&["Private"])),
            ("revision", preview.get("revision").unwrap().clone()),
            ("total", 1usize.into()),
        ]);
        engine
            .request(&object([
                ("op", "organize".into()),
                ("field", "title".into()),
                ("edit", edit),
            ]))
            .unwrap();
        assert_eq!(
            coverage(&dir).unwrap().get("missing_title_tag"),
            Some(&0usize.into())
        );

        storage::store(&dir.join(".mpx-bootstrap"), b"pending").unwrap();
        assert_eq!(coverage(&dir), Err(storage::CHANGED));
        std::fs::remove_file(dir.join(".mpx-bootstrap")).unwrap();
        storage::store(&dir.join("organize.mpx"), b"bad edits").unwrap();
        assert!(coverage(&dir).is_err());
        std::fs::remove_file(dir.join("organize.mpx")).unwrap();
        storage::store(&dir.join("library.mpx"), b"truncated").unwrap();
        assert!(coverage(&dir).is_err());
    }

    fn list(items: &[&str]) -> Value {
        Value::Array(items.iter().copied().map(Value::from).collect())
    }

    #[test]
    fn timing_markers_alone_are_not_lyric_text() {
        assert!(!timed("[ar:marker]\n[00:01] [00:02]\n[00:03]<00:03.5>"));
        assert!(timed("[00:01][00:02]marker"));
        assert!(timed("[00:01]\n[00:02]<00:02.5>marker"));
        assert!(!timed("[00:60]invalid"));
    }

    #[test]
    fn embedded_text_is_verbatim_and_skips_the_sidecar() {
        let raw = "  [00:00.12]α\r\n";
        for key in [
            "LYRICS",
            "lyrics-eng",
            "lyricſ-ſpa",
            "Lyrics_SPA",
            "uSlt",
            "unsynced lyrics",
            "Unsynchronized_Lyrics",
            "SYNCED-LYRICS",
            "synchronizedlyrics",
            "lrc",
            "©LYR",
        ] {
            let tags = object([(key, list(&["   ", "bad\0text", raw]))]);
            assert_eq!(
                lyrics(&tags, false, || Err("changed")),
                Ok(object([
                    ("text", raw.into()),
                    ("source", "embedded".into())
                ]))
            );
        }
        let at_limit = "é".repeat(MAX_LYRICS / 2);
        let tags = object([("lyrics", list(&[&at_limit]))]);
        assert_eq!(
            lyrics(&tags, false, || Err("missing"))
                .unwrap()
                .get("source"),
            Some(&"embedded".into())
        );
    }

    #[test]
    fn sidecars_are_strict_and_bom_aware() {
        let tags = object([
            ("lyrics_URL", list(&["ignored"])),
            ("lyrics-eng-extra", list(&["ignored"])),
            ("USLT", list(&[&"é".repeat(MAX_LYRICS / 2 + 1)])),
        ]);
        let raw = " 🦀\r\n";
        for bytes in [
            raw.as_bytes().to_vec(),
            format!("\u{feff}{raw}").into_bytes(),
            format!("\u{feff}{raw}")
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
            format!("\u{feff}{raw}")
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect(),
        ] {
            assert_eq!(
                lyrics(&tags, false, || sidecar(|_| Ok(Some(bytes.clone())))),
                Ok(object([("text", raw.into()), ("source", "sidecar".into())]))
            );
        }
        assert_eq!(
            lyrics(&tags, false, || Err("unavailable")),
            Err("unavailable")
        );
        let none = object([("text", "".into()), ("source", "none".into())]);
        assert_eq!(lyrics(&tags, false, || Ok(None)), Ok(none.clone()));
        for bytes in [
            vec![],
            vec![0xff],
            vec![0xff, 0xfe, 0],
            vec![0xfe, 0xff, 0xd8, 0],
            b"a\0b".to_vec(),
            b"\n \t".to_vec(),
            vec![b'X'; MAX_LYRICS + 1],
        ] {
            assert_eq!(
                lyrics(&tags, false, || sidecar(|_| Ok(Some(bytes.clone())))),
                Ok(none.clone())
            );
        }
    }

    #[test]
    fn sidecar_uses_the_first_decodable_nonblank_sibling() {
        let upper = "[00:02]Cue";
        for bytes in [
            b" \r\t".as_slice(),
            b"\xff",
            b"\xff\xfe\x41",
            b"\xfe\xff\xd8\x00",
            b"a\0b",
        ] {
            let mut reads = Vec::new();
            let result = sidecar(|ext| {
                reads.push(ext.to_owned());
                Ok(Some(if ext == "lrc" {
                    bytes.to_vec()
                } else {
                    upper.as_bytes().to_vec()
                }))
            });
            assert_eq!(reads, ["lrc", "LRC"]);
            assert_eq!(result, Ok(Some(upper.to_owned())));
        }
        for first in [
            Ok(Some(b"[00:99]plain".to_vec())),
            Err("invalid"),
            Err("changed"),
            Err("unavailable"),
        ] {
            let result = sidecar(|ext| {
                assert_eq!(ext, "lrc");
                first.clone()
            });
            assert_eq!(result, first.map(|_| Some("[00:99]plain".to_owned())));
        }
    }

    #[test]
    fn link_filter_requires_a_web_host_and_valid_port() {
        for link in [
            "https://example.invalid",
            "HTTP://x:65535/?u=a@b",
            "https://[::1]:443/x",
            "http://[fe80::1%25en0]/",
            "http://[v1.a]/",
            "https://例.invalid/é",
        ] {
            assert!(web_link(link));
        }
        for link in [
            "file:///a",
            "javascript:x",
            "https://",
            "https:///x",
            "https://:8",
            "https://u:p@x",
            "https://@x",
            "https://a\\b",
            "https://a b",
            "https://a\n",
            "https://[",
            "http://[invalid]",
            "http://[::1]junk",
            "http://x:0",
            "http://x:-1",
            "https://x:65536",
            "https://x:1:1",
            "https://x＠y",
            "https://x/\u{7f}",
        ] {
            assert!(!web_link(link));
        }
        assert!(!web_link(&format!("http://{}", "a".repeat(2042))));
    }

    fn record(release: &str, disc: u32, track: u32, seq: u32, year: &str, tags: Value) -> Value {
        object([
            ("release", release.into()),
            ("disc_no", disc.into()),
            ("track_no", track.into()),
            ("seq", seq.into()),
            ("year", year.into()),
            ("tags", tags),
        ])
    }

    #[test]
    fn artist_counts_unsorted_copies_and_uses_index_order() {
        let rows = [
            record(
                "a",
                2,
                1,
                1,
                "2003",
                object([
                    ("bio", list(&["later"])),
                    ("label", list(&["Label"])),
                    ("Genre", list(&["Z", " A "])),
                    ("producer", list(&["Two"])),
                ]),
            ),
            record(
                "b",
                1,
                1,
                2,
                "1999",
                object([
                    ("artist-bio", list(&["later"])),
                    ("record_label", list(&["Label"])),
                    (
                        "artist_url",
                        list(&["file:///x", " https://example.invalid/ "]),
                    ),
                    ("comment", list(&["ignore"])),
                    ("Composer", list(&["One"])),
                ]),
            ),
            record(
                "a",
                1,
                3,
                5,
                "１２３４",
                object([("bio", list(&["later"]))]),
            ),
            record("a", 1, 2, 4, "2003", object([("bio", list(&["later"]))])),
            record(
                "a",
                1,
                2,
                3,
                "000X",
                object([
                    ("artist biography", list(&[" ", " first ", "second"])),
                    ("genre", list(&["A"])),
                    ("credits", list(&["Raw"])),
                ]),
            ),
        ];
        assert_eq!(
            artist("  Band ", rows.into_iter()),
            Ok(object([
                ("name", "Band".into()),
                ("tracks", 5usize.into()),
                ("releases", 2usize.into()),
                ("years", list(&["1999", "2003"])),
                ("genres", list(&["A", "Z"])),
                ("labels", list(&["Label"])),
                (
                    "credits",
                    list(&["Composer — One", "Producer — Two", "Raw"])
                ),
                ("bio", "first".into()),
                ("links", list(&["https://example.invalid/"])),
            ]))
        );
    }

    #[test]
    fn artist_caps_apply_to_earliest_distinct_values_before_sorting() {
        let rows = (0..80).rev().map(|i| {
            let value = format!("{:02}", 99 - i);
            record(
                "a",
                1,
                i,
                i,
                "",
                object([
                    ("genre", list(&[&value, &value])),
                    ("publisher", list(&[&"é".repeat(257), &value])),
                    ("writer", list(&[&value])),
                    ("website", list(&[&format!("https://x/{value}")])),
                ]),
            )
        });
        let data = artist("x", rows).unwrap();
        for key in ["genres", "labels", "credits"] {
            let values = data.get(key).unwrap().as_array().unwrap();
            assert_eq!(values.len(), 64);
            assert!(values[0].as_str().unwrap().ends_with("36"));
        }
        let links = data.get("links").unwrap().as_array().unwrap();
        assert_eq!(links.len(), 16);
        assert_eq!(links[0], "https://x/84".into());
        let row = record(
            "a",
            0,
            0,
            0,
            "",
            object([("bio", list(&[&"é".repeat(8193)]))]),
        );
        assert_eq!(
            artist("x", [row].into_iter()).unwrap().get("bio"),
            Some(&"é".repeat(8192).into())
        );
        for name in ["", " \t", "a\0b", &"x".repeat(1025)] {
            assert_eq!(artist(name, std::iter::empty()), Err("invalid"));
        }
        assert_eq!(
            artist("x", std::iter::empty()).unwrap().get("tracks"),
            Some(&0usize.into())
        );
    }
}
