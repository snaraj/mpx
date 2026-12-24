//! Single-stream Ogg. Assemble only the identification and comment packets.
//! The final page gives the sample count without scanning the audio.
use super::*;

const MAX_PACKET: usize = 16 << 20;
const MAX_PAGE: usize = 27 + 255 + 255 * 255;

struct Page {
    flags: u8,
    serial: u32,
    sequence: u32,
    granule: u64,
    lacing: Vec<u8>,
}

fn page(src: &mut Region<'_>) -> Result<Page> {
    require(&src.read::<5>()? == b"OggS\0")?;
    let flags = src.byte()?;
    require(flags < 8)?;
    let granule = src.le64()?;
    let serial = src.le32()?;
    let sequence = src.le32()?;
    src.skip(4)?; // CRC
    let n = src.byte()?;
    let lacing = src.take(n.into())?.bytes(255)?;
    require(lacing.iter().map(|&n| u64::from(n)).sum::<u64>() <= src.left())?;
    Ok(Page {
        flags,
        serial,
        sequence,
        granule,
        lacing,
    })
}

fn last_granule(mut src: Region<'_>, serial: u32, sequence: u32) -> Result<u64> {
    src.skip(src.left().saturating_sub(MAX_PAGE as u64))?;
    let tail = src.bytes(MAX_PAGE)?;
    for (i, magic) in tail.windows(5).enumerate().rev() {
        if magic != b"OggS\0" {
            continue;
        }
        let mut body = Region::slice(&tail[i..]);
        let Ok(last) = page(&mut body) else { continue };
        if last.flags & 6 == 4
            && last.serial == serial
            && last.sequence >= sequence
            && last.lacing.iter().map(|&n| u64::from(n)).sum::<u64>() == body.left()
        {
            require(last.granule <= i64::MAX as u64)?;
            return Ok(last.granule);
        }
    }
    Err("invalid")
}

fn identification(mut packet: Region<'_>) -> Result<(&'static str, u32, u32, u64)> {
    let mut prefix = packet;
    if &prefix.read::<8>()? == b"OpusHead" {
        require(prefix.byte()? < 16)?;
        let channels = u32::from(prefix.byte()?);
        let pre_skip = u64::from(prefix.le16()?);
        prefix.skip(6)?;
        if prefix.byte()? == 0 {
            require(channels <= 2)?;
        } else {
            prefix.skip(2 + u64::from(channels))?;
        }
        Ok(("opus", 48000, channels, pre_skip))
    } else {
        require(&packet.read::<7>()? == b"\x01vorbis" && packet.le32()? == 0)?;
        let channels = u32::from(packet.byte()?);
        let rate = packet.le32()?;
        packet.skip(12)?;
        let sizes = packet.byte()?;
        require(sizes & 15 >= 6 && sizes >> 4 <= 13 && sizes & 15 <= sizes >> 4)?;
        require(packet.byte()? & 1 == 1 && packet.left() == 0)?;
        Ok(("vorbis", rate, channels, 0))
    }
}

pub(super) fn parse(source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let mut src = source;
    let mut packet = Vec::new();
    let mut info = None;
    let mut serial = None;
    for sequence in 0..MAX_CHUNKS as u32 {
        meta.chunk()?;
        let p = page(&mut src)?;
        require(p.sequence == sequence && *serial.get_or_insert(p.serial) == p.serial)?;
        require((p.flags & 2 != 0) == (sequence == 0))?;
        require((p.flags & 1 != 0) == !packet.is_empty())?;
        let mut len = 0;
        for &n in &p.lacing {
            len += n as usize;
            if n == 255 {
                continue;
            }
            append(&mut packet, &mut src, len, info.is_some())?;
            len = 0;
            let mut data = Region::slice(&packet);
            if let Some((codec, rate, channels, pre_skip)) = info {
                if codec == "opus" {
                    require(&data.read::<8>()? == b"OpusTags")?;
                } else {
                    require(&data.read::<7>()? == b"\x03vorbis")?;
                }
                flac::comments(&mut data, &mut meta, true)?;
                if codec == "vorbis" {
                    require(data.byte()? & 1 == 1)?;
                }
                let end = last_granule(source, p.serial, sequence)?;
                let samples = end.checked_sub(pre_skip).ok_or("invalid")?;
                // Only native FLAC exposes a picture descriptor array.
                meta.pictures.clear();
                return meta.finish(codec, rate, channels, None, samples as f64 / rate as f64);
            }
            info = Some(identification(data)?);
            packet.clear();
        }
        append(&mut packet, &mut src, len, info.is_some())?;
        require(p.flags & 4 == 0)?;
    }
    Err("invalid")
}

fn append(dst: &mut Vec<u8>, src: &mut Region<'_>, len: usize, tags: bool) -> Result<()> {
    let start = dst.len();
    require(start + len <= if tags { MAX_PACKET } else { 4096 })?;
    dst.resize(start + len, 0);
    src.read_into(&mut dst[start..])
}
