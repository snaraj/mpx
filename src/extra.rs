//! Read-only metadata operations. Links are returned as text, never resolved.
use crate::json::{object, Value};
use crate::Result;
use std::collections::{BTreeSet, HashSet};
use std::net::Ipv6Addr;
use std::rc::Rc;

const MAX_LYRICS: usize = 256 * 1024;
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

pub fn lyrics(
    tags: &Value,
    prefer_timed: bool,
    sidecar: impl FnOnce() -> Result<Option<Vec<u8>>>,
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
        Ok(bytes) => bytes.as_deref().and_then(decode_sidecar),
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

fn credit(key: &str) -> Option<&'static str> {
    Some(match key {
        "composer" => "Composer",
        "lyricist" => "Lyricist",
        "writer" => "Writer",
        "performer" => "Performer",
        "conductor" => "Conductor",
        "producer" => "Producer",
        "engineer" => "Engineer",
        "arranger" => "Arranger",
        "remixer" => "Remixer",
        _ => return None,
    })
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
                    "artistbio" | "artistbiography" | "biography" | "bio" => {
                        if bio.as_ref().is_none_or(|(p, _)| &at < p) {
                            bio = Some((at.clone(), value.chars().take(8192).collect()));
                        }
                    }
                    "artistnotes" | "artistdescription" | "artistcomment"
                        if value.len() <= 8192 && !value.contains('\0') =>
                    {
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

#[cfg(test)]
mod tests {
    use super::*;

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
                lyrics(&tags, false, || Ok(Some(bytes))),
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
            assert_eq!(lyrics(&tags, false, || Ok(Some(bytes))), Ok(none.clone()));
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
