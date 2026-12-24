use super::*;

pub(super) fn parse(mut source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let size = source.le32()?;
    let mut riff = source.take(size.into())?;
    require(&riff.read::<4>()? == b"WAVE")?;
    let (mut fmt, mut data) = (None, None);
    while riff.left() != 0 {
        let (name, mut chunk) = next(&mut riff, &mut meta)?;
        match &name {
            b"fmt " => {
                require(fmt.is_none())?;
                fmt = Some(format(chunk)?);
            }
            b"data" => {
                require(data.is_none())?;
                data = Some(chunk.left());
            }
            b"LIST" if &chunk.read::<4>()? == b"INFO" => info(chunk, &mut meta)?,
            _ => {}
        }
    }
    let (codec, rate, channels, bits, align) = fmt.ok_or("invalid")?;
    let size = data.ok_or("invalid")?;
    require(size % align == 0)?;
    meta.finish(
        &codec,
        rate,
        channels,
        Some(bits),
        (size / align) as f64 / rate as f64,
    )
}

fn next<'a>(region: &mut Region<'a>, meta: &mut Builder) -> Result<([u8; 4], Region<'a>)> {
    meta.chunk()?;
    let name = region.read()?;
    let size = region.le32()?;
    let chunk = region.take(size.into())?;
    // Some writers omit the pad byte on the last chunk.
    if size & 1 != 0 && region.left() != 0 {
        region.skip(1)?;
    }
    Ok((name, chunk))
}

fn format(mut block: Region<'_>) -> Result<(String, u32, u32, u32, u64)> {
    let mut code = u32::from(block.le16()?);
    let channels = u32::from(block.le16()?);
    let rate = block.le32()?;
    let byte_rate = u64::from(block.le32()?);
    let align = u64::from(block.le16()?);
    let width = u32::from(block.le16()?);
    let mut bits = width;
    if code == 0xfffe {
        let extension = u64::from(block.le16()?);
        require(extension >= 22 && extension <= block.left())?;
        let valid = u32::from(block.le16()?);
        if valid != 0 {
            bits = valid;
        }
        block.skip(4)?; // speaker mask
        code = block.le32()?;
        require(block.read::<12>()? == [0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113])?;
    }
    require(channels != 0 && rate != 0 && bits != 0 && bits <= width && width <= 64)?;
    require(
        align == u64::from(channels * width.div_ceil(8)) && byte_rate == u64::from(rate) * align,
    )?;
    let codec = match code {
        1 if width <= 8 => "pcm_u8".to_owned(),
        1 => format!("pcm_s{width}le"),
        3 if matches!(width, 32 | 64) && bits == width => format!("pcm_f{width}le"),
        _ => return Err("invalid"),
    };
    Ok((codec, rate, channels, bits, align))
}

fn info(mut list: Region<'_>, meta: &mut Builder) -> Result<()> {
    while list.left() != 0 {
        let (name, chunk) = next(&mut list, meta)?;
        let raw = chunk.bytes(meta.text_left)?;
        let end = raw.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
        let text = &raw[..end];
        let key = match &name {
            b"INAM" => "title",
            b"IART" => "artist",
            b"IPRD" | b"IALB" => "album",
            b"IGNR" => "genre",
            b"ICRD" => "date",
            b"ICMT" => "comment",
            b"ICOP" => "copyright",
            b"ITRK" | b"IPRT" => "track",
            b"ISFT" => "software",
            b"IENG" => "engineer",
            b"IMUS" => "composer",
            b"IWRI" => "writer",
            b"ISRC" => "source",
            b"ISBJ" => "subject",
            b"IKEY" => "keywords",
            b"ILNG" => "language",
            b"IPUB" => "publisher",
            b"ILYR" => "lyrics",
            b"IURL" => "url",
            _ => ascii(&name)?,
        };
        match std::str::from_utf8(text) {
            Ok(s) => meta.tag(key, s.strip_prefix('\u{feff}').unwrap_or(s), raw.len())?,
            Err(_) => meta.tag(key, &windows_1252(text), raw.len())?,
        }
    }
    Ok(())
}

fn windows_1252(bytes: &[u8]) -> String {
    const EXTRA: [char; 32] = [
        '€', '�', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '�', 'Ž', '�', '�', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '�', 'ž', 'Ÿ',
    ];
    bytes
        .iter()
        .map(|&b| match b {
            128..=159 => EXTRA[(b - 128) as usize],
            _ => char::from(b),
        })
        .collect()
}
