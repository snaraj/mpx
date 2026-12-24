//! Plain ID3v2.3/4 and MPEG-1 Layer III with a checked Xing/Info index.
use super::*;

fn syncsafe(data: [u8; 4]) -> Result<u32> {
    let mut n = 0;
    for byte in data {
        require(byte < 128)?;
        n = (n << 7) | u32::from(byte);
    }
    Ok(n)
}

pub(super) fn id3(source: &mut Region<'_>, meta: &mut Builder) -> Result<()> {
    require(&source.read::<3>()? == b"ID3")?;
    let version = source.byte()?;
    require(matches!(version, 3 | 4) && source.read::<2>()? == [0, 0])?;
    let size = syncsafe(source.read()?)?;
    require(size <= 16 << 20)?;
    let mut tag = source.take(size.into())?;
    while tag.left() != 0 {
        meta.chunk()?;
        let mut name = [0; 4];
        let n = tag.left().min(4) as usize;
        tag.read_into(&mut name[..n])?;
        if name[0] == 0 {
            require(name == [0; 4])?;
            let mut padding = [0; 8192];
            while tag.left() != 0 {
                meta.check_time()?;
                let n = tag.left().min(padding.len() as u64) as usize;
                tag.read_into(&mut padding[..n])?;
                require(padding[..n].iter().all(|&b| b == 0))?;
            }
            break;
        }
        require(
            name.iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
        )?;
        let len = if version == 4 {
            syncsafe(tag.read()?)?
        } else {
            tag.be32()?
        };
        require(len != 0 && tag.read::<2>()? == [0, 0])?;
        let frame = tag.take(len.into())?;
        match &name {
            b"COMM" | b"USLT" | [b'T', ..] => text(&name, frame, meta)?,
            b"WOAR" => {
                let raw = frame.bytes(meta.text_left)?;
                let value = latin1(&raw);
                meta.tag("artist_url", value.trim_end_matches('\0'), raw.len())?;
            }
            b"APIC" => picture(frame, meta)?,
            _ => {}
        }
    }
    if version == 3 {
        combine_date(&mut meta.tags);
    }
    Ok(())
}

fn latin1(data: &[u8]) -> String {
    data.iter().copied().map(char::from).collect()
}

pub(super) fn decode(data: &[u8], encoding: u8) -> Result<String> {
    let (bytes, little) = match encoding {
        0 => return Ok(latin1(data)),
        1 => match data {
            [0xff, 0xfe, rest @ ..] => (rest, true),
            [0xfe, 0xff, rest @ ..] => (rest, false),
            _ => return Err("invalid"),
        },
        2 => (data, false),
        3 => {
            return std::str::from_utf8(data)
                .map(str::to_owned)
                .map_err(|_| "invalid")
        }
        _ => return Err("invalid"),
    };
    utf16(bytes, little)
}

fn text(name: &[u8; 4], mut frame: Region<'_>, meta: &mut Builder) -> Result<()> {
    require(frame.left() <= meta.text_left as u64)?;
    let encoding = frame.byte()?;
    if matches!(name, b"COMM" | b"USLT") {
        frame.skip(3)?; // language
    }
    let data = decode(&frame.bytes(meta.text_left)?, encoding)?;
    let mut key = match name {
        b"TIT2" => "title",
        b"TPE1" => "artist",
        b"TPE2" => "album_artist",
        b"TALB" => "album",
        b"TYER" | b"TDRC" => "date",
        b"TDAT" => "tdat",
        b"TCON" => "genre",
        b"TRCK" => "track",
        b"TPOS" => "disc",
        b"TCOM" => "composer",
        b"TSSE" => "encoder",
        b"TBPM" => "bpm",
        b"TPUB" => "publisher",
        b"TCOP" => "copyright",
        b"COMM" => "comment",
        b"USLT" => "lyrics",
        b"TEXT" => "lyricist",
        b"TPE3" => "conductor",
        b"TPE4" => "remixer",
        _ => ascii(name)?,
    };
    let mut values = data.as_str();
    if matches!(name, b"TXXX" | b"COMM" | b"USLT") {
        let (description, rest) = values.split_once('\0').ok_or("invalid")?;
        if name == b"TXXX" {
            key = description;
        }
        values = rest;
    }
    for value in values.strip_suffix('\0').unwrap_or(values).split('\0') {
        meta.tag(key, value.strip_prefix('\u{feff}').unwrap_or(value), 0)?;
    }
    Ok(())
}

fn picture(mut frame: Region<'_>, meta: &mut Builder) -> Result<()> {
    if meta.art.is_some() || frame.left() > (ART_LIMIT + 4096) as u64 {
        return Ok(());
    }
    let encoding = frame.byte()?;
    require(encoding <= 3)?;
    let mut peek = frame;
    let prefix = peek.take(frame.left().min(4096))?.bytes(4096)?;
    let end = prefix.iter().position(|&c| c == 0).ok_or("invalid")?;
    let mime = &prefix[..end];
    let kind = *prefix.get(end + 1).ok_or("invalid")?;
    if kind != 3 || mime == b"-->" {
        return Ok(());
    }
    let rest = &prefix[end + 2..];
    let unit = if matches!(encoding, 1 | 2) { 2 } else { 1 };
    let terminator = rest
        .chunks_exact(unit)
        .position(|s| s.iter().all(|&b| b == 0))
        .ok_or("invalid")?;
    frame.skip((end + 2 + (terminator + 1) * unit) as u64)?;
    meta.cover(frame, mime)
}

// TYER + TDAT represent YYYY and DDMM. Preserve uncertain fields as supplied.
fn combine_date(tags: &mut BTreeMap<String, Vec<String>>) {
    let (Some([year]), Some([date])) = (
        tags.get("date").map(Vec::as_slice),
        tags.get("tdat").map(Vec::as_slice),
    ) else {
        return;
    };
    if year.len() != 4
        || date.len() != 4
        || !year.bytes().chain(date.bytes()).all(|b| b.is_ascii_digit())
    {
        return;
    }
    let digits = |s: &str| s.bytes().fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
    let y = digits(year);
    let day = digits(&date[..2]);
    let month = digits(&date[2..]);
    let max = match month {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return,
    };
    if y > 0 && (1..=max).contains(&day) {
        tags.insert("date".into(), vec![format!("{year}-{month:02}-{day:02}")]);
        tags.remove("tdat");
    }
}

struct Frame<'a> {
    rate: u32,
    channels: u32,
    base: u64,
    body: Region<'a>,
}

fn frame<'a>(source: &mut Region<'a>) -> Result<Frame<'a>> {
    const KBPS: [u64; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    let [sync, layer, params, mode] = source.read()?;
    require(sync == 0xff && layer == 0xfb && mode & 3 != 2)?;
    let bitrate = params >> 4;
    let frequency = (params >> 2) & 3;
    require((1..=14).contains(&bitrate) && frequency < 3)?;
    let rate = [44100, 48000, 32000][frequency as usize];
    let base = 144000 * KBPS[bitrate as usize] / u64::from(rate);
    let padding = u64::from((params >> 1) & 1);
    let channels = if mode >> 6 == 3 { 1 } else { 2 };
    Ok(Frame {
        rate,
        channels,
        base,
        body: source.take(base + padding - 4)?,
    })
}

pub(super) fn parse(mut source: Region<'_>, mut meta: Builder) -> Result<Metadata> {
    let total = source.left();
    let Frame {
        rate,
        channels,
        body: mut info,
        ..
    } = frame(&mut source)?;
    info.skip(if channels == 1 { 17 } else { 32 })?;
    let marker = info.read::<4>()?;
    require(matches!(&marker, b"Info" | b"Xing"))?;
    let flags = info.be32()?;
    require(flags & 1 != 0 && flags <= 15)?;
    let count = u64::from(info.be32()?);
    require(count > 0)?;
    if flags & 2 != 0 {
        require(u64::from(info.be32()?) == total)?;
    }
    if flags & 4 != 0 {
        info.skip(100)?;
    }
    if flags & 8 != 0 {
        info.skip(4)?;
    }
    let mut samples = count * 1152;
    if info.left() >= 36 {
        let ext = info.read::<36>()?;
        if matches!(&ext[..4], b"LAME" | b"Lavc" | b"Lavf") {
            // Encoder delay and end padding occupy adjacent 12-bit fields.
            let trim = u32::from_be_bytes([0, ext[21], ext[22], ext[23]]);
            let skip = u64::from((trim >> 12) + (trim & 4095));
            require(skip < samples)?;
            samples -= skip;
            meta.tag("encoder", ascii(&ext[..9])?.trim_end_matches('\0'), 0)?;
        }
    }
    // Check the first indexed frame and the count against possible byte
    // lengths. Never estimate the duration from the nominal bitrate.
    let next = frame(&mut source)?;
    require(next.rate == rate && next.channels == channels)?;
    let (min, max) = if &marker == b"Info" {
        (next.base, next.base + 1)
    } else {
        (
            144000 * 32 / u64::from(rate),
            144000 * 320 / u64::from(rate) + 1,
        )
    };
    require(((count - 1) * min..=(count - 1) * max).contains(&source.left()))?;
    meta.finish("mp3", rate, channels, None, samples as f64 / rate as f64)
}
