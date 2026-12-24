use super::*;

pub(super) fn parse(mut source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    // STREAMINFO must appear exactly once, first, with its standard size.
    meta.chunk()?;
    let header = source.be32()?;
    require(header & 0x7fff_ffff == 34)?;
    let mut stream = source.take(34)?;
    stream.skip(10)?;
    let packed = stream.be64()?;
    let rate = (packed >> 44) as u32;
    let channels = ((packed >> 41) & 7) as u32 + 1;
    let bits = ((packed >> 36) & 31) as u32 + 1;
    let samples = packed & ((1 << 36) - 1);
    require(rate != 0 && bits >= 4)?;

    let mut last = header >> 31 != 0;
    while !last {
        meta.chunk()?;
        let header = source.be32()?;
        last = header >> 31 != 0;
        let mut block = source.take((header & 0xff_ffff) as u64)?;
        match (header >> 24) & 127 {
            0 | 127 => return Err("invalid"),
            4 => {
                comments(&mut block, &mut meta, false)?;
                require(block.left() == 0)?;
            }
            6 => picture(block, &mut meta)?,
            _ => {}
        }
    }
    meta.finish(
        "flac",
        rate,
        channels,
        Some(bits),
        samples as f64 / rate as f64,
    )
}

pub(super) fn comments(block: &mut Region<'_>, meta: &mut Builder, ogg: bool) -> Result<()> {
    let vendor = block.le32()?;
    block.skip(vendor.into())?;
    let count = block.le32()? as usize;
    require(count <= meta.tags_left)?;
    for _ in 0..count {
        let size = block.le32()?;
        let limit = if ogg { 16 << 20 } else { meta.text_left + 1 };
        let raw = block.take(size.into())?.view(limit)?;
        let text = std::str::from_utf8(&raw).map_err(|_| "invalid")?;
        let (key, value) = text.split_once('=').ok_or("invalid")?;
        require(key.len() <= 256 && key.bytes().all(|c| (32..=125).contains(&c)))?;
        if ogg && key.eq_ignore_ascii_case("metadata_block_picture") {
            // Ogg stores FLAC picture blocks inside Base64 comments. A
            // malformed optional picture need not discard the audio stream.
            if meta.art.is_none() && value.len() <= (ART_LIMIT + 65536).div_ceil(3) * 4 {
                if let Ok(bytes) = crate::codec::unbase64(value) {
                    let _ = picture(Region::slice(&bytes), meta);
                }
            }
        } else {
            meta.tag(key, value, 0)?;
        }
    }
    Ok(())
}

fn picture(mut block: Region<'_>, meta: &mut Builder) -> Result<()> {
    require(meta.pictures.len() < MAX_PICTURES)?;
    let kind = block.be32()?;
    let size = block.be32()?;
    let mut mime = ascii(&block.take(size.into())?.bytes(256)?)?.to_ascii_lowercase();
    if mime == "image/jpg" {
        mime = "image/jpeg".into();
    }
    let description = block.be32()?;
    block.skip(description.into())?;
    let width = block.be32()?;
    let height = block.be32()?;
    let bits = block.be32()?;
    block.skip(4)?; // indexed colours
    let size = block.be32()?;
    require(block.left() == u64::from(size))?;
    if mime == "-->" {
        return Ok(());
    }
    if kind == 3 {
        meta.cover(block, mime.as_bytes())?;
    }
    meta.pictures.push(object([
        ("type", kind.into()),
        ("mime", mime.into()),
        ("width", width.into()),
        ("height", height.into()),
        ("bits", bits.into()),
        ("size", size.into()),
    ]));
    Ok(())
}
