//! Per-library playlists. The directory lock covers read, revision check and publish.
//! Names are display data only. No part of a request is used as a path.
use crate::{
    json::{self, object, Value as V},
    storage, Result,
};
use std::{collections::HashSet, io::Read, path::Path};
const MAX_BYTES: u64 = 4 << 20;
const MAX_LISTS: usize = 4096;
const MAX_TRACKS: usize = 500; // room::sequence must accept the complete playlist
const MAX_REV: u64 = (1u64 << 53) - 1;

fn key(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn text<'a>(v: &'a V, field: &str) -> Result<&'a str> {
    v.get(field).and_then(V::as_str).ok_or("invalid")
}
fn rev(v: &V) -> Result<u64> {
    v.get("rev")
        .and_then(V::as_u64)
        .filter(|n| *n <= MAX_REV)
        .ok_or("invalid")
}
fn validate(v: &V) -> Result<&[V]> {
    let name = text(v, "name")?;
    let tracks = v.get("tracks").and_then(V::as_array).ok_or("invalid")?;
    if !matches!(v,V::Object(obj) if obj.len()==4)
        || !key(text(v, "id")?)
        || name.is_empty()
        || name.trim() != name
        || name.encode_utf16().count() > 80
        || name.chars().any(char::is_control)
        || tracks.len() > MAX_TRACKS
        || !tracks.iter().all(|t| t.as_str().is_some_and(key))
    {
        return Err("invalid");
    }
    rev(v)?;
    Ok(tracks)
}
fn load(dir: &Path) -> Result<Vec<V>> {
    let f = match storage::private_file(&dir.join("lists.json")) {
        Ok(f) => f,
        Err("missing") => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut data = String::new();
    f.take(MAX_BYTES + 1)
        .read_to_string(&mut data)
        .map_err(|_| "unavailable")?;
    if data.len() as u64 > MAX_BYTES {
        return Err("range");
    }
    let V::Array(rows) = json::parse(&data)? else {
        return Err("invalid");
    };
    if rows.len() > MAX_LISTS {
        return Err("range");
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    for r in &rows {
        validate(r)?;
        if !ids.insert(text(r, "id")?) || !names.insert(text(r, "name")?) {
            return Err("invalid");
        }
    }
    Ok(rows)
}
pub fn request(root: &Path, req: &V, exists: impl Fn(&str) -> bool) -> Result<V> {
    let dir = root.join("playlists-v1");
    storage::state_fd(root)?;
    storage::subdir(&dir)?;
    let _lock = storage::lock(&dir)?;
    let mut rows = load(&dir)?;
    let action = text(req, "action")?;
    if action == "list" {
        return Ok(object([("lists", V::Array(rows))]));
    }
    let id = text(req, "id")?;
    if !key(id) {
        return Err("invalid");
    }
    let pos = rows.iter().position(|r| text(r, "id") == Ok(id));
    let old = pos.map(|p| &rows[p]);
    match (old, req.get("expected")) {
        (Some(row), Some(n)) if Some(rev(row)?) == n.as_u64() => {}
        (None, Some(V::Null)) if action == "put" => {}
        _ => return Err("changed"),
    }
    match action {
        "check" => return Ok(object([("current", true.into())])),
        "delete" => {
            rows.remove(pos.ok_or("changed")?);
        }
        "put" => {
            let next = req.get("list").ok_or("invalid")?;
            let tracks = validate(next)?;
            let version = match old {
                None => 0,
                Some(v) => rev(v)? + 1,
            };
            if text(next, "id")? != id || rev(next)? != version {
                return Err("invalid");
            }
            let name = text(next, "name")?;
            if rows
                .iter()
                .any(|r| text(r, "id") != Ok(id) && text(r, "name") == Ok(name))
            {
                return Err("duplicate");
            }
            // Missing media may be retained, reordered or removed but never newly referenced.
            let mut absent: std::collections::HashMap<&str, usize> =
                std::collections::HashMap::new();
            if let Some(row) = old {
                for t in validate(row)? {
                    *absent.entry(t.as_str().ok_or("invalid")?).or_default() += 1;
                }
            }
            for t in tracks {
                let key = t.as_str().ok_or("invalid")?;
                if !exists(key) {
                    let n = absent.get_mut(key).ok_or("missing")?;
                    *n = n.checked_sub(1).ok_or("missing")?;
                }
            }
            if let Some(i) = pos {
                rows[i] = next.clone()
            } else if rows.len() < MAX_LISTS {
                rows.push(next.clone())
            } else {
                return Err("range");
            }
        }
        _ => return Err("invalid"),
    }
    let bytes = V::Array(rows).stringify();
    if bytes.len() as u64 > MAX_BYTES {
        return Err("range");
    }
    // Validate the parser's token budget too, to avoid an unreadable publication.
    json::parse(&bytes).map_err(|_| "range")?;
    storage::store(&dir.join("lists.json"), bytes.as_bytes())?;
    Ok(object([("saved", true.into())]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn temp() -> Temp {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(storage::nonce().unwrap());
        storage::state_dir(&dir).unwrap();
        Temp(dir)
    }
    fn run(d: &Temp, s: &str) -> Result<V> {
        request(&d.0, &json::parse(s).unwrap(), |id| id == "song")
    }
    const PUT: &str = r#"{"action":"put","id":"a","expected":null,"list":{"id":"a","rev":0,"name":"Two","tracks":["song","song"]}}"#;
    #[test]
    fn shared_lifecycle() {
        let d = temp();
        run(&d, PUT).unwrap();
        assert_eq!(run(&d, PUT), Err("changed"));
        let check = r#"{"action":"check","id":"a","expected":0}"#;
        run(&d, check).unwrap();
        assert_eq!(run(&d, &PUT.replace("\"a\"", "\"b\"")), Err("duplicate"));
        let update = PUT
            .replace("null", "0")
            .replace("rev\":0", "rev\":1")
            .replace("Two", "New");
        run(&d, &update).unwrap();
        let data = run(&d, r#"{"action":"list"}"#).unwrap().stringify();
        assert!(data.contains("\"song\",\"song\"") && data.contains("New"));
        assert_eq!(run(&d, check), Err("changed"));
        assert_eq!(run(&d, &check.replace("check", "delete")), Err("changed"));
        run(&d, r#"{"action":"delete","id":"a","expected":1}"#).unwrap();
        assert_eq!(
            run(&d, r#"{"action":"list"}"#).unwrap().stringify(),
            r#"{"lists":[]}"#
        );
    }
    #[test]
    fn refuse_bad_rows_and_untrusted_state() {
        let d = temp();
        assert_eq!(run(&d, &PUT.replace("song", "other")), Err("missing"));
        assert_eq!(run(&d, &PUT.replace("\"a\"", "\"../\"")), Err("invalid"));
        let path = d.0.join("playlists-v1/lists.json");
        storage::store(&path, b"truncated").unwrap();
        assert!(run(&d, PUT).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"truncated");
        let d = temp();
        std::os::unix::fs::symlink(&d.0, d.0.join("playlists-v1")).unwrap();
        assert!(run(&d, PUT).is_err());
    }
}
