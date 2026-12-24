//! Monkey's Audio and WavPack share the APEv2 tag footer.
use super::*;

pub(super) fn monkey(source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let mut src = source;
    src.skip(4)?;
    require(src.le16()? >= 3980)?; // modern descriptor layout
    src.skip(2)?;
    let descriptor = u64::from(src.le32()?);
    let header = u64::from(src.le32()?);
    let seek = u64::from(src.le32()?);
    let wave_header = u64::from(src.le32()?);
    let frames = src.le64()?;
    let tail = u64::from(src.le32()?);
    require(descriptor >= 52 && header >= 24)?;
    src.skip(descriptor - 36)?;
    let mut info = src.take(header)?;
    src.skip(seek + wave_header)?;
    src.skip(frames)?;
    src.skip(tail)?;
    info.skip(4)?;
    let per_frame = u64::from(info.le32()?);
    let last = u64::from(info.le32()?);
    let count = u64::from(info.le32()?);
    let bits = u32::from(info.le16()?);
    let channels = u32::from(info.le16()?);
    let rate = info.le32()?;
    require(count > 0 && last > 0 && last <= per_frame && matches!(bits, 8 | 16 | 24 | 32))?;
    let samples = (count - 1) * per_frame + last;
    tags(src, &mut meta)?;
    meta.finish(
        "ape",
        rate,
        channels,
        Some(bits),
        samples as f64 / rate as f64,
    )
}

pub(super) fn wavpack(mut src: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    const RATES: [u32; 15] = [
        6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200,
        96000, 192000,
    ];
    let mut channels = 0;
    let mut format = None;
    // The first group has one block per mono or stereo stream.
    loop {
        meta.chunk()?;
        require(&src.read::<4>()? == b"wvpk")?;
        let size = src.le32()?;
        let mut block = src.take(size.into())?;
        require((0x402..=0x410).contains(&block.le16()?))?;
        require(block.byte()? == 0)?;
        let high = u64::from(block.byte()?);
        let low = block.le32()?;
        require(low != u32::MAX && block.le32()? == 0)?;
        let total = (high << 32) + u64::from(low) - high;
        let count = u64::from(block.le32()?);
        let flags = block.le32()?;
        block.skip(4)?; // checksum
        require(count > 0 && count <= total && flags & 0x80000000 == 0)?;
        require((flags & 0x800 != 0) == (channels == 0))?;
        let rate = *RATES.get(((flags >> 23) & 15) as usize).ok_or("invalid")?;
        let width = 8 * (1 + (flags & 3));
        let shift = (flags >> 13) & 31;
        require(shift < width)?;
        let bits = width - shift;
        let current = (total, count, rate, bits);
        require(*format.get_or_insert(current) == current)?;
        channels += if flags & 4 != 0 { 1 } else { 2 };
        require(channels <= 1024)?;
        if flags & 0x1000 != 0 {
            tags(src, &mut meta)?;
            return meta.finish(
                "wavpack",
                rate,
                channels,
                Some(bits),
                total as f64 / rate as f64,
            );
        }
    }
}

fn tags(mut tail: Region<'_>, meta: &mut Builder) -> Result<()> {
    // An optional ID3v1 trailer may follow the APE footer.
    if tail.left() >= 128 {
        let mut id = tail;
        id.skip(id.left() - 128)?;
        if &id.read::<3>()? == b"TAG" {
            tail.end -= 128;
        }
    }
    if tail.left() < 32 {
        return Ok(());
    }
    let mut footer = tail;
    footer.skip(footer.left() - 32)?;
    if &footer.read::<8>()? != b"APETAGEX" {
        return Ok(());
    }
    require(footer.le32()? == 2000)?;
    let size = u64::from(footer.le32()?);
    let count = footer.le32()? as usize;
    require((32..=16 << 20).contains(&size) && size <= tail.left() && count <= meta.tags_left)?;
    tail.skip(tail.left() - size)?;
    let mut items = tail.take(size - 32)?;
    for _ in 0..count {
        meta.check_time()?;
        let len = items.le32()?;
        let flags = items.le32()?;
        let mut peek = items;
        let prefix = peek.take(items.left().min(256))?.bytes(256)?;
        let end = prefix.iter().position(|&c| c == 0).ok_or("invalid")?;
        require(
            end >= 2
                && prefix[..end]
                    .iter()
                    .all(|b| (32..=126).contains(b) && *b != b'='),
        )?;
        let key = ascii(&prefix[..end])?;
        items.skip(end as u64 + 1)?;
        let mut value = items.take(len.into())?;
        match (flags >> 1) & 3 {
            0 => {
                let raw = value.bytes(meta.text_left)?;
                let text = std::str::from_utf8(&raw).map_err(|_| "invalid")?;
                for v in text.split('\0') {
                    meta.tag(key, v, 0)?;
                }
            }
            1 if key.eq_ignore_ascii_case("Cover Art (Front)") && meta.art.is_none() => {
                // Binary value starts with a NUL-terminated filename. Never use it.
                let mut peek = value;
                let prefix = peek.take(value.left().min(4096))?.bytes(4096)?;
                if let Some(end) = prefix.iter().position(|&c| c == 0) {
                    value.skip(end as u64 + 1)?;
                    meta.cover(value, b"")?;
                }
            }
            _ => {}
        }
    }
    require(items.left() == 0)
}
