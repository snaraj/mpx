//! Windows Media Audio in ASF. Inspect header objects only, including
//! UTF-16 metadata and embedded WM/Picture attributes.
use super::*;

// GUIDs in ASF wire order.
const HEADER: [u8; 16] = *b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c";
const FILE: [u8; 16] = *b"\xa1\xdc\xab\x8c\x47\xa9\xcf\x11\x8e\xe4\0\xc0\x0c\x20\x53\x65";
const STREAM: [u8; 16] = *b"\x91\x07\xdc\xb7\xb7\xa9\xcf\x11\x8e\xe6\0\xc0\x0c\x20\x53\x65";
const AUDIO: [u8; 16] = *b"\x40\x9e\x69\xf8\x4d\x5b\xcf\x11\xa8\xfd\0\x80\x5f\x5c\x44\x2b";
const CONTENT: [u8; 16] = *b"\x33\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c";
const EXTENDED: [u8; 16] = *b"\x40\xa4\xd0\xd2\x07\xe3\xd2\x11\x97\xf0\0\xa0\xc9\x5e\xa8\x50";
const EXTENSION: [u8; 16] = *b"\xb5\x03\xbf\x5f\x2e\xa9\xcf\x11\x8e\xe3\0\xc0\x0c\x20\x53\x65";
const METADATA: [u8; 16] = *b"\xea\xcb\xf8\xc5\xaf\x5b\x77\x48\x84\x67\xaa\x8c\x44\xfa\x4c\xca";
const LIBRARY: [u8; 16] = *b"\x94\x1c\x23\x44\x98\x94\xd1\x49\xa1\x41\x1d\x13\x4e\x45\x70\x54";

fn next<'a>(src: &mut Region<'a>, meta: &mut Builder) -> Result<([u8; 16], Region<'a>)> {
    meta.chunk()?;
    let id = src.read()?;
    let size = src.le64()?.checked_sub(24).ok_or("invalid")?;
    Ok((id, src.take(size)?))
}

pub(super) fn parse(mut source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let (id, mut header) = next(&mut source, &mut meta)?;
    require(id == HEADER)?;
    let count = header.le32()? as usize;
    require(count <= meta.chunks_left)?;
    header.skip(2)?;
    let mut duration = None;
    let mut audio = None;
    for _ in 0..count {
        let (kind, mut data) = next(&mut header, &mut meta)?;
        match kind {
            FILE => {
                require(duration.is_none())?;
                data.skip(40)?;
                let ticks = data.le64()?;
                data.skip(8)?;
                let preroll = data.le64()?.checked_mul(10_000).ok_or("invalid")?;
                duration = Some(ticks.saturating_sub(preroll) as f64 / 10_000_000.0);
            }
            STREAM if audio.is_none() && data.read::<16>()? == AUDIO => {
                data.skip(24)?;
                let len = data.le32()?;
                data.skip(10)?;
                let mut fmt = data.take(len.into())?;
                let codec = match fmt.le16()? {
                    0x160 => "wmav1",
                    0x161 => "wmav2",
                    0x162 => "wmapro",
                    0x163 => "wmalossless",
                    _ => return Err("invalid"),
                };
                let channels = u32::from(fmt.le16()?);
                let rate = fmt.le32()?;
                fmt.skip(6)?;
                let width = u32::from(fmt.le16()?);
                let bits = (codec == "wmalossless").then_some(width);
                audio = Some((codec, rate, channels, bits));
            }
            CONTENT => {
                let mut lengths = [0; 5];
                for n in &mut lengths {
                    *n = data.le16()?;
                }
                for (key, n) in ["title", "artist", "copyright", "comment", "rating"]
                    .into_iter()
                    .zip(lengths)
                {
                    if n > 0 {
                        text(key, data.take(n.into())?, &mut meta)?;
                    }
                }
            }
            EXTENDED => attributes(data, false, &mut meta)?,
            EXTENSION => {
                data.skip(18)?;
                let len = data.le32()?;
                let mut ext = data.take(len.into())?;
                while ext.left() != 0 {
                    let (id, info) = next(&mut ext, &mut meta)?;
                    if matches!(id, METADATA | LIBRARY) {
                        attributes(info, true, &mut meta)?;
                    }
                }
            }
            _ => {}
        }
    }
    require(header.left() == 0)?;
    let (codec, rate, channels, bits) = audio.ok_or("invalid")?;
    meta.finish(codec, rate, channels, bits, duration.ok_or("invalid")?)
}

fn text(key: &str, data: Region<'_>, meta: &mut Builder) -> Result<()> {
    let bytes = data.bytes(meta.text_left)?;
    let value = utf16(&bytes, true)?;
    meta.tag(key, value.trim_end_matches('\0'), bytes.len())
}

fn attributes(mut data: Region<'_>, wide: bool, meta: &mut Builder) -> Result<()> {
    let count = data.le16()? as usize;
    require(count <= meta.tags_left)?;
    for _ in 0..count {
        meta.chunk()?;
        if wide {
            data.skip(4)?;
        }
        let n = data.le16()?;
        let (name, kind, size) = if wide {
            let kind = data.le16()?;
            let size = data.le32()?;
            (data.take(n.into())?, kind, size)
        } else {
            (data.take(n.into())?, data.le16()?, u32::from(data.le16()?))
        };
        let name = utf16(&name.bytes(1024)?, true)?
            .trim_end_matches('\0')
            .to_lowercase();
        let key = match name.as_str() {
            "wm/albumartist" => "album_artist",
            "wm/albumtitle" => "album",
            "wm/genre" => "genre",
            "wm/year" => "date",
            "wm/tracknumber" => "track",
            "wm/partofset" => "disc",
            "wm/composer" => "composer",
            "wm/lyrics" => "lyrics",
            "wm/publisher" => "publisher",
            "wm/encodedby" => "encoded_by",
            "author" => "artist",
            "description" => "comment",
            other => other,
        };
        let mut value = data.take(size.into())?;
        match kind {
            0 => text(key, value, meta)?,
            1 if key == "wm/picture" && meta.art.is_none() => picture(value, meta)?,
            2 | 3 if size == 4 => meta.tag(key, &value.le32()?.to_string(), 0)?,
            4 if size == 8 => meta.tag(key, &value.le64()?.to_string(), 0)?,
            2 | 5 if size == 2 => meta.tag(key, &value.le16()?.to_string(), 0)?,
            _ => {}
        }
    }
    Ok(())
}

fn picture(mut value: Region<'_>, meta: &mut Builder) -> Result<()> {
    if value.byte()? != 3 {
        return Ok(());
    }
    let n = u64::from(value.le32()?);
    if n > ART_LIMIT as u64 || n > value.left() || value.left() - n > 4096 {
        return Ok(());
    }
    let prefix = value.take(value.left() - n)?.bytes(4096)?;
    let header = utf16(&prefix, true)?;
    let Some((mime, description)) = header.split_once('\0') else {
        return Ok(());
    };
    if description.ends_with('\0') {
        meta.cover(value, mime.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: [u8; 16], data: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend((24 + data.len() as u64).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn wma_preroll_utf16_and_embedded_cover() {
        let mut header = vec![4, 0, 0, 0, 1, 2];
        let mut props = vec![0; 40];
        props.extend(25_000_000u64.to_le_bytes());
        props.extend([0; 8]);
        props.extend(500u64.to_le_bytes());
        props.extend([0; 16]);
        header.extend(block(FILE, &props));
        let mut stream = AUDIO.to_vec();
        stream.extend([0; 24]);
        stream.extend(16u32.to_le_bytes());
        stream.extend([0; 10]);
        stream.extend(b"\x61\x01\x02\0\x80\xbb\0\0");
        stream.extend([0; 6]);
        stream.extend([16, 0]);
        header.extend(block(STREAM, &stream));
        header.extend(block(CONTENT, b"\x04\0\0\0\0\0\0\0\0\0\xe9\0\0\0"));
        let name: Vec<_> = "WM/Picture\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut image = vec![3, 3, 0, 0, 0];
        image.extend("image/jpeg\0\0".encode_utf16().flat_map(u16::to_le_bytes));
        image.extend([255, 216, 255]);
        let mut attrs = vec![1, 0];
        attrs.extend((name.len() as u16).to_le_bytes());
        attrs.extend(name);
        attrs.extend([1, 0]);
        attrs.extend((image.len() as u16).to_le_bytes());
        attrs.extend(image);
        header.extend(block(EXTENDED, &attrs));
        let file = block(HEADER, &header);
        let got = inspect(Region::slice(&file), ".wma").unwrap();
        assert_eq!(got.audio.get("codec").unwrap().as_str(), Some("wmav2"));
        assert_eq!(got.audio.get("duration"), Some(&Value::from(2.0)));
        assert_eq!(got.tags["title"], ["é"]);
        assert_eq!(got.art, Some(vec![255, 216, 255]));
        assert!(inspect(Region::slice(&file[..file.len() - 1]), ".wma").is_err());
    }
}
