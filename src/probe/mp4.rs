//! ISO BMFF audio sample descriptions and iTunes metadata. Follow only
//! known box paths, never media references, sample offsets or external URLs.
use super::*;

fn atom<'a>(src: &mut Region<'a>, meta: &mut Builder) -> Result<([u8; 4], Region<'a>)> {
    meta.chunk()?;
    let size = src.be32()?;
    let kind = src.read()?;
    let len = match size {
        0 => src.left(),
        1 => src.be64()?.checked_sub(16).ok_or("invalid")?,
        n => u64::from(n.checked_sub(8).ok_or("invalid")?),
    };
    Ok((kind, src.take(len)?))
}

fn child<'a>(mut src: Region<'a>, key: &[u8; 4], meta: &mut Builder) -> Result<Region<'a>> {
    while src.left() > 0 {
        let (kind, data) = atom(&mut src, meta)?;
        if &kind == key {
            return Ok(data);
        }
    }
    Err("invalid")
}

fn timeline(mut data: Region<'_>) -> Result<(u32, u64)> {
    let version = data.byte()?;
    require(version <= 1)?;
    data.skip(if version == 1 { 19 } else { 11 })?;
    let scale = data.be32()?;
    require(scale > 0)?;
    let ticks = if version == 1 {
        data.be64()?
    } else {
        u64::from(data.be32()?)
    };
    let unknown = if version == 1 {
        u64::MAX
    } else {
        u64::from(u32::MAX)
    };
    Ok((scale, if ticks == unknown { 0 } else { ticks }))
}

struct Audio {
    codec: &'static str,
    rate: u32,
    channels: u32,
    bits: Option<u32>,
    duration: f64,
    edit_ticks: Option<u64>,
}

pub(super) fn parse(mut src: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let (kind, mut brands) = atom(&mut src, &mut meta)?;
    require(&kind == b"ftyp")?;
    let brand = brands.read::<4>()?;
    let minor = brands.be32()?;
    if brand.is_ascii() {
        meta.tag("major_brand", ascii(&brand)?, 0)?;
        meta.tag("minor_version", &minor.to_string(), 0)?;
    }
    if brands.left() > 0 && brands.left() <= 4096 && brands.left() % 4 == 0 {
        let raw = brands.bytes(4096)?;
        if raw.is_ascii() {
            meta.tag("compatible_brands", ascii(&raw)?, 0)?;
        }
    }
    let mut movie = None;
    let mut media = false;
    while src.left() > 0 {
        let (kind, data) = atom(&mut src, &mut meta)?;
        match &kind {
            b"moov" => require(movie.replace(data).is_none())?,
            b"mdat" => media = true,
            _ => {}
        }
    }
    require(media)?;
    let mut movie = movie.ok_or("invalid")?;
    let mut stream = None;
    let mut timescale = None;
    while movie.left() > 0 {
        let (kind, mut data) = atom(&mut movie, &mut meta)?;
        match &kind {
            b"mvhd" => timescale = Some(timeline(data)?.0),
            b"trak" if stream.is_none() => stream = track(data, &mut meta)?,
            b"meta" => tags(data, &mut meta)?,
            b"udta" => {
                while data.left() > 0 {
                    let (key, item) = atom(&mut data, &mut meta)?;
                    if &key == b"meta" {
                        tags(item, &mut meta)?;
                    }
                }
            }
            _ => {}
        }
    }
    let audio = stream.ok_or("invalid")?;
    let duration = match (audio.edit_ticks, timescale) {
        (Some(ticks), Some(scale)) => ticks as f64 / scale as f64,
        _ => audio.duration,
    };
    meta.finish(
        audio.codec,
        audio.rate,
        audio.channels,
        audio.bits,
        duration,
    )
}

fn track(mut trak: Region<'_>, meta: &mut Builder) -> Result<Option<Audio>> {
    let (mut mdia, mut edit_ticks) = (None, None);
    while trak.left() != 0 {
        let (key, data) = atom(&mut trak, meta)?;
        match &key {
            b"mdia" => mdia = Some(data),
            b"edts" => {
                // A single normal-speed edit often trims AAC encoder delay.
                let mut edits = child(data, b"elst", meta)?;
                let v = edits.be32()?;
                if edits.be32()? == 1 && matches!(v, 0 | 0x01000000) {
                    let ticks = if v == 0 {
                        u64::from(edits.be32()?)
                    } else {
                        edits.be64()?
                    };
                    let start = if v == 0 {
                        i64::from(edits.be32()? as i32)
                    } else {
                        edits.be64()? as i64
                    };
                    if start >= 0 && edits.be32()? == 0x10000 {
                        edit_ticks = Some(ticks);
                    }
                }
            }
            _ => {}
        }
    }
    let mdia = mdia.ok_or("invalid")?;
    let mut handler = child(mdia, b"hdlr", meta)?;
    handler.skip(8)?;
    if &handler.read::<4>()? != b"soun" {
        return Ok(None);
    }
    let (scale, ticks) = timeline(child(mdia, b"mdhd", meta)?)?;
    let minf = child(mdia, b"minf", meta)?;
    let table = child(minf, b"stbl", meta)?;
    let mut descriptions = child(table, b"stsd", meta)?;
    require(descriptions.be32()? == 0 && descriptions.be32()? > 0)?;
    let (kind, mut entry) = atom(&mut descriptions, meta)?;
    entry.skip(8)?; // reserved, data reference index
    let version = entry.be16()?;
    require(version <= 1)?;
    entry.skip(6)?;
    let mut channels = u32::from(entry.be16()?);
    entry.skip(6)?;
    let mut rate = entry.be32()? >> 16;
    if version == 1 {
        entry.skip(16)?;
    }
    let (codec, bits) = match &kind {
        b"alac" => {
            let mut config = child(entry, b"alac", meta)?;
            if config.left() == 28 {
                config.skip(4)?;
            }
            require(config.left() == 24)?;
            config.skip(5)?;
            let depth = config.byte()?;
            config.skip(3)?;
            channels = u32::from(config.byte()?);
            config.skip(10)?;
            rate = config.be32()?;
            ("alac", Some(u32::from(depth)))
        }
        b"mp4a" => {
            while entry.left() != 0 {
                let (name, data) = atom(&mut entry, meta)?;
                if &name == b"esds" {
                    (rate, channels) = aac_config(data)?;
                    break;
                }
            }
            ("aac", None)
        }
        _ => return Err("invalid"),
    };
    Ok(Some(Audio {
        codec,
        rate,
        channels,
        bits,
        duration: ticks as f64 / scale as f64,
        edit_ticks,
    }))
}

fn descriptor<'a>(src: &mut Region<'a>, id: u8) -> Result<Region<'a>> {
    require(src.byte()? == id)?;
    let mut len = 0u64;
    for _ in 0..4 {
        let b = src.byte()?;
        len = (len << 7) | u64::from(b & 127);
        if b < 128 {
            return src.take(len);
        }
    }
    Err("invalid")
}

// AAC's sample entry often claims stereo even for mono files. Prefer the
// AudioSpecificConfig inside the elementary stream descriptor when present.
fn aac_config(mut data: Region<'_>) -> Result<(u32, u32)> {
    data.skip(4)?;
    let mut es = descriptor(&mut data, 3)?;
    es.skip(2)?;
    let flags = es.byte()?;
    if flags & 128 != 0 {
        es.skip(2)?;
    }
    if flags & 64 != 0 {
        let n = es.byte()?;
        es.skip(n.into())?;
    }
    if flags & 32 != 0 {
        es.skip(2)?;
    }
    let mut decoder = descriptor(&mut es, 4)?;
    require(matches!(decoder.byte()?, 0x40 | 0x66..=0x68))?;
    decoder.skip(12)?;
    let mut config = descriptor(&mut decoder, 5)?;
    let bits = config.be16()?;
    let object = bits >> 11;
    require(matches!(object, 1..=5 | 17 | 23 | 29))?;
    let mut index = (bits >> 7) & 15;
    let mut channels = u32::from((bits >> 3) & 15);
    require((1..=7).contains(&channels))?;
    if channels == 7 {
        channels = 8;
    }
    if matches!(object, 5 | 29) {
        index = ((bits & 7) << 1) | u16::from(config.byte()? >> 7);
        if object == 29 {
            channels = 2;
        }
    }
    let rate = *aac::RATES.get(index as usize).ok_or("invalid")?;
    Ok((rate, channels))
}

fn tags(mut data: Region<'_>, meta: &mut Builder) -> Result<()> {
    data.skip(4)?;
    while data.left() > 0 {
        let (kind, mut list) = atom(&mut data, meta)?;
        if &kind != b"ilst" {
            continue;
        }
        while list.left() > 0 {
            let (key, mut item) = atom(&mut list, meta)?;
            let mut custom = String::new();
            while item.left() > 0 {
                let (name, mut value) = atom(&mut item, meta)?;
                match &name {
                    b"name" if &key == b"----" => {
                        value.skip(4)?;
                        custom = String::from_utf8(value.bytes(1024)?).map_err(|_| "invalid")?;
                    }
                    b"data" => tag(&key, &custom, value, meta)?,
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn tag(name: &[u8; 4], custom: &str, mut data: Region<'_>, meta: &mut Builder) -> Result<()> {
    let ty = data.be32()?;
    data.skip(4)?; // locale
    let key = match name {
        b"covr" => {
            return match ty {
                13 => meta.cover(data, b"image/jpeg"),
                14 => meta.cover(data, b"image/png"),
                0 => meta.cover(data, b""),
                _ => Ok(()),
            }
        }
        b"trkn" | b"disk" => {
            data.skip(2)?;
            let index = data.be16()?;
            let total = data.be16()?;
            let value = if total == 0 {
                index.to_string()
            } else {
                format!("{index}/{total}")
            };
            return meta.tag(if name == b"trkn" { "track" } else { "disc" }, &value, 0);
        }
        b"tmpo" => return meta.tag("tempo", &data.be16()?.to_string(), 0),
        b"cpil" => return meta.tag("compilation", &data.byte()?.to_string(), 0),
        b"\xa9nam" => "title",
        b"\xa9ART" => "artist",
        b"\xa9alb" => "album",
        b"aART" => "album_artist",
        b"\xa9gen" => "genre",
        b"\xa9day" => "date",
        b"\xa9cmt" => "comment",
        b"\xa9wrt" => "composer",
        b"\xa9too" => "encoder",
        b"\xa9lyr" => "lyrics",
        b"\xa9grp" => "grouping",
        b"\xa9cpy" | b"cprt" => "copyright",
        b"desc" => "description",
        b"----" if !custom.is_empty() => custom,
        _ => return Ok(()),
    };
    if matches!(ty, 0..=2) {
        let raw = data.bytes(meta.text_left)?;
        let text = mp3::decode(&raw, if ty == 2 { 2 } else { 3 })?;
        meta.tag(key, text.trim_end_matches('\0'), raw.len())?;
    }
    Ok(())
}
