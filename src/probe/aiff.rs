//! Uncompressed AIFF and common PCM/float AIFF-C.
use super::*;

fn common(mut chunk: Region<'_>, compressed: bool) -> Result<(String, u32, u32, u32, u32)> {
    let channels = u32::from(chunk.be16()?);
    let frames = chunk.be32()?;
    let bits = u32::from(chunk.be16()?);
    // Positive normalized 80-bit extended rate, with an explicit integer bit.
    let exponent = chunk.be16()?;
    let mantissa = chunk.be64()?;
    require((16383..=16409).contains(&exponent) && mantissa >> 63 == 1)?;
    let rate = (mantissa >> (16383 + 63 - exponent)) as u32;
    let code = if compressed {
        chunk.read::<4>()?
    } else {
        *b"NONE"
    };
    let bytes = bits.div_ceil(8);
    let codec = match &code {
        b"NONE" | b"twos" | b"sowt" if (1..=4).contains(&bytes) => {
            let order = if bytes == 1 {
                ""
            } else if &code == b"sowt" {
                "le"
            } else {
                "be"
            };
            format!("pcm_s{}{order}", bytes * 8)
        }
        b"fl32" | b"FL32" if bits == 32 => "pcm_f32be".into(),
        b"fl64" | b"FL64" if bits == 64 => "pcm_f64be".into(),
        _ => return Err("invalid"),
    };
    Ok((codec, rate, channels, bits, frames))
}

pub(super) fn parse(mut source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let size = source.be32()?;
    let mut form = source.take(size.into())?;
    let compressed = match &form.read::<4>()? {
        b"AIFF" => false,
        b"AIFC" => true,
        _ => return Err("invalid"),
    };
    let mut fmt = None;
    let mut sound_size = None;
    let mut id3 = false;
    while form.left() != 0 {
        meta.chunk()?;
        let name = form.read::<4>()?;
        let len = form.be32()?;
        let mut data = form.take(len.into())?;
        if len & 1 != 0 && form.left() > 0 {
            form.skip(1)?;
        }
        match &name {
            b"COMM" => {
                require(fmt.is_none())?;
                fmt = Some(common(data, compressed)?);
            }
            b"SSND" => {
                require(sound_size.is_none())?;
                let offset = data.be32()?;
                data.skip(4 + u64::from(offset))?;
                sound_size = Some(data.left());
            }
            b"ID3 " => {
                require(!id3)?;
                id3 = true;
                mp3::id3(&mut data, &mut meta)?;
            }
            _ => {
                let key = match &name {
                    b"NAME" => "title",
                    b"AUTH" => "artist",
                    b"(c) " => "copyright",
                    b"ANNO" => "comment",
                    _ => continue,
                };
                let raw = data.bytes(meta.text_left)?;
                let value = String::from_utf8_lossy(&raw);
                meta.tag(key, value.trim_end_matches('\0'), raw.len())?;
            }
        }
    }
    let (codec, rate, channels, bits, frames) = fmt.ok_or("invalid")?;
    let bytes = u64::from(channels * bits.div_ceil(8)) * u64::from(frames);
    require(sound_size.ok_or("invalid")? >= bytes)?;
    meta.finish(
        &codec,
        rate,
        channels,
        Some(bits),
        frames as f64 / rate as f64,
    )
}
