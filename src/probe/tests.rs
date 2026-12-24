//! Synthetic metadata only. Data extents stand in for skipped payloads.
use super::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0";

fn read(data: &[u8], suffix: &str) -> Result<Metadata> {
    inspect(Region::slice(data), suffix)
}

fn field(meta: &Metadata, key: &str) -> Value {
    meta.audio.get(key).unwrap().clone()
}

fn comments(items: &[&[u8]]) -> Vec<u8> {
    let mut out = b"\x04\0\0\0Test".to_vec();
    out.extend((items.len() as u32).to_le_bytes());
    for item in items {
        out.extend((item.len() as u32).to_le_bytes());
        out.extend(*item);
    }
    out
}

fn picture(kind: u32, mime: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    out.extend((mime.len() as u32).to_be_bytes());
    out.extend(mime);
    out.extend(b"\0\0\0\x03abc");
    for n in [1, 2, 24, 0, data.len() as u32] {
        out.extend(n.to_be_bytes());
    }
    out.extend(data);
    out
}

fn flac(blocks: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"fLaC\0\0\0\x22".to_vec();
    out.extend([0; 10]);
    out.extend(((96000u64 << 44) | (1 << 41) | (23 << 36) | 144000).to_be_bytes());
    out.extend([0; 16]);
    let mut last = 4;
    for (kind, block) in blocks {
        last = out.len();
        out.push(*kind);
        out.extend(&(block.len() as u32).to_be_bytes()[1..]);
        out.extend(block);
    }
    out[last] |= 128;
    out
}

#[test]
fn flac_tags_picture_order_and_fields() {
    let input = flac(&[
        (1, vec![0; 57]),
        (
            4,
            comments(&[
                b"ARTIST=A",
                b"artist=B",
                b"Artist=A",
                "TITLE=橙=é".as_bytes(),
                b"EDITION=  A  ",
                b"custom=",
            ]),
        ),
        (6, picture(3, b"-->", b"reference")),
        (6, picture(4, b"IMAGE/JPG", JPEG)),
        (6, picture(3, b"image/png", JPEG)),
        (6, picture(3, b"image/png", b"not an image")),
        (6, picture(3, b"", PNG)),
        (6, picture(3, b"image/jpeg", JPEG)),
    ]);
    let got = read(&input, ".flac").unwrap();
    assert_eq!(got.tags["artist"], ["A", "B", "A"]);
    assert_eq!(got.tags["title"], ["橙=é"]);
    assert_eq!(got.tags["edition"], ["  A  "]);
    assert_eq!(got.tags["custom"], [""]);
    assert_eq!(got.art.as_deref(), Some(PNG));
    assert_eq!(field(&got, "codec"), "flac".into());
    assert_eq!(field(&got, "sample_rate"), 96000u32.into());
    assert_eq!(field(&got, "channels"), 2u32.into());
    assert_eq!(field(&got, "bits"), 24u32.into());
    assert_eq!(field(&got, "duration"), 1.5.into());
    let pics = field(&got, "pictures");
    let list = pics.as_array().unwrap();
    assert_eq!(list.len(), 5);
    assert_eq!(
        list[0],
        object([
            ("mime", "image/jpeg".into()),
            ("type", 4u32.into()),
            ("bits", 24u32.into()),
            ("width", 1u32.into()),
            ("height", 2u32.into()),
            ("size", JPEG.len().into())
        ])
    );
    assert!(got.audio.get("art").is_none() && got.audio.get("tags").is_none());
    for n in 0..input.len() {
        assert!(read(&input[..n], ".flac").is_err());
    }
}

#[test]
fn flac_sample_count_precision_and_unmodified_timed_text() {
    let mut input = flac(&[
        (4, comments(&[b"LYRICS=[00:02.5]X\r\n", b"ARTIST=A"])),
        (4, comments(&[b"artist=B"])),
    ]);
    for count in [0, (1u64 << 36) - 1] {
        let packed = (192000u64 << 44) | (7 << 41) | (31 << 36) | count;
        input[18..26].copy_from_slice(&packed.to_be_bytes());
        let got = read(&input, ".flac").unwrap();
        assert_eq!(field(&got, "channels"), 8u32.into());
        assert_eq!(field(&got, "bits"), 32u32.into());
        assert_eq!(field(&got, "duration"), (count as f64 / 192000.0).into());
        assert_eq!(got.tags["lyrics"], ["[00:02.5]X\r\n"]);
        assert_eq!(got.tags["artist"], ["A", "B"]);
    }
}

#[test]
fn flac_bad_headers_comments_and_pictures() {
    for block in [
        (0, vec![0; 34]),
        (127, vec![]),
        (4, vec![0xff; 4]),
        (4, comments(&[b"x"])),
        (4, comments(&[b"="])),
        (4, comments(&[b"x=\xff"])),
        (4, comments(&[b"~=x"])),
        (4, [comments(&[]), vec![0]].concat()),
        (6, vec![0; 31]),
        (6, picture(3, b"\xff", PNG)),
        (6, picture(3, b"image/png", PNG)[..44].to_vec()),
    ] {
        assert!(read(&flac(&[block]), ".flac").is_err());
    }
    let mut bad = flac(&[]);
    bad[18..26].fill(0);
    assert!(read(&bad, ".flac").is_err());
    assert!(read(&flac(&[]), ".wav").is_err());
    assert!(read(&flac(&vec![(1, vec![]); MAX_CHUNKS]), ".flac").is_err());
    assert!(read(
        &flac(&vec![(6, picture(4, b"", JPEG)); MAX_PICTURES + 1]),
        ".flac"
    )
    .is_err());
}

#[test]
fn parser_budgets_cover_duplicate_values_and_padding() {
    let mut b = Builder::new();
    b.text_left = 5;
    let input = flac(&[(4, comments(&[b"X=aa", b"Y=bb"]))]);
    assert!(flac::parse(Region::slice(&input[4..]), b).is_err());
    let mut b = Builder::new();
    b.tags_left = 2;
    let tag = id3(4, &[(b"TPE1", b"\x03X\0Y\0Z")]);
    assert!(mp3::id3(&mut Region::slice(&tag), &mut b).is_err());
    let mut b = Builder::new();
    b.text_left = 16;
    let mut info = b"INFO".to_vec();
    info.extend(chunk(b"INAM", &[0; 12]));
    info.extend(chunk(b"INAM", &[0; 12]));
    let input = wave(PCM, 0, &chunk(b"LIST", &info));
    assert!(wave::parse(Region::slice(&input[4..]), b).is_err());
}

#[test]
fn budgets_and_inclusive_art_limit() {
    let mut b = Builder::new();
    b.text_left = 4;
    b.tag("x", "α", 0).unwrap();
    assert!(b.tag("y", "b", 0).is_err());
    let mut b = Builder::new();
    b.tags_left = 0;
    assert!(b.tag("x", "", 0).is_err());
    let mut b = Builder::new();
    let mut bytes = vec![0; ART_LIMIT + 1];
    bytes[..JPEG.len()].copy_from_slice(JPEG);
    b.cover(Region::slice(&bytes), b"image/jpeg").unwrap();
    assert!(b.art.is_none());
    b.cover(Region::slice(&bytes[1..]), b"").unwrap();
    assert!(b.art.is_none());
    b.cover(Region::slice(&bytes[..ART_LIMIT]), b"image/jpeg")
        .unwrap();
    assert_eq!(b.art.unwrap().len(), ART_LIMIT);
}

fn chunk(id: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(bytes);
    if bytes.len() % 2 != 0 {
        out.push(0);
    }
    out
}

fn wave(fmt: &[u8], len: usize, extra: &[u8]) -> Vec<u8> {
    let mut out = b"WAVE".to_vec();
    out.extend(chunk(b"fmt ", fmt));
    out.extend(chunk(b"data", &vec![0; len]));
    out.extend(extra);
    chunk(b"RIFF", &out)
}

const PCM: &[u8] = b"\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0";

#[test]
fn wave_after_data_info_and_encodings() {
    let mut list = b"INFO".to_vec();
    list.extend(chunk(b"IART", b"A\0"));
    list.extend(chunk(b"IART", b"Ren\xe9\x80\0"));
    list.extend(chunk(b"INAM", b"\xef\xbb\xbfTitle\0\0"));
    list.extend(chunk(b"ITRK", b"3/9"));
    list.extend(chunk(b"IXYZ", "音楽".as_bytes()));
    list.extend(chunk(b"ILYR", b"[00:01]x\r\n\0"));
    let extra = [chunk(b"JUNK", b"x"), chunk(b"LIST", &list)].concat();
    let input = wave(PCM, 4800, &extra);
    let got = read(&input, ".wave").unwrap();
    assert_eq!(got.tags["artist"], ["A", "René€"]);
    assert_eq!(got.tags["title"], ["Title"]);
    assert_eq!(got.tags["track"], ["3/9"]);
    assert_eq!(got.tags["ixyz"], ["音楽"]);
    assert_eq!(got.tags["lyrics"], ["[00:01]x\r\n"]);
    assert_eq!(
        got.audio,
        object([
            ("codec", "pcm_s16le".into()),
            ("channels", 2u32.into()),
            ("bits", 16u32.into()),
            ("sample_rate", 48000u32.into()),
            ("duration", 0.025.into())
        ])
    );
    assert!(read(&input[..input.len() - 1], ".wav").is_err());
}

#[test]
fn wave_extensible_float_and_bad_sizes() {
    let mut fmt = b"\xfe\xff\x02\0\x80\xbb\0\0\0\xdc\x05\0\x08\0\x20\0".to_vec();
    fmt.extend(b"\x16\0\x18\0\x03\0\0\0\x01\0\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71");
    let got = read(&wave(&fmt, 4800, &[]), ".wav").unwrap();
    assert_eq!(field(&got, "bits"), 24u32.into());
    assert_eq!(field(&got, "duration"), 0.0125.into());
    fmt[..2].copy_from_slice(&[3, 0]);
    assert_eq!(
        field(&read(&wave(&fmt[..16], 0, &[]), ".wav").unwrap(), "codec"),
        "pcm_f32le".into()
    );
    for bad in [
        wave(PCM, 1, &[]),
        wave(&[0; 16], 0, &[]),
        wave(PCM, 0, &chunk(b"fmt ", PCM)),
        wave(PCM, 0, &chunk(b"data", &[])),
        wave(PCM, 0, &chunk(b"LIST", b"INFOINAM\x04\0\0\0")),
    ] {
        assert!(read(&bad, ".wav").is_err());
    }
}

fn syncsafe(n: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|s| ((n >> s) & 127) as u8)
}

fn id3(v: u8, fields: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut tag = Vec::new();
    for (name, data) in fields {
        tag.extend(*name);
        tag.extend(if v == 3 {
            (data.len() as u32).to_be_bytes()
        } else {
            syncsafe(data.len())
        });
        tag.extend([0, 0]);
        tag.extend(*data);
    }
    tag.extend([0; 10]);
    let mut out = b"ID3".to_vec();
    out.extend([v, 0, 0]);
    out.extend(syncsafe(tag.len()));
    out.extend(tag);
    out
}

fn index(mono: bool, trim: bool) -> Vec<u8> {
    // Only two headers and an index are parsed. Remaining bytes are extents
    // used for validating the declared count, not encoded audio.
    let header = [0xff, 0xfb, 0x90, if mono { 0xc0 } else { 0x64 }];
    let mut out = header.to_vec();
    out.resize(if mono { 21 } else { 36 }, 0);
    out.extend(if mono { b"Xing" } else { b"Info" });
    for n in [15u32, 4, 417 * 5] {
        out.extend(n.to_be_bytes());
    }
    out.extend([0; 104]);
    if trim {
        out.extend(b"Lavc63.1.");
        out.extend([0; 12]);
        out.extend([0x24, 0x02, 0xd0]);
    }
    out.resize(417, 0);
    out.extend(header);
    out.resize(417 * 5, 0);
    out
}

#[test]
fn mp3_info_v23_tags_apic_date_and_trim() {
    let apic = [b"\0image/png\0\x03front\0".as_slice(), PNG].concat();
    let mut tag = id3(
        3,
        &[
            (b"TIT2", b"\0Ren\xe9\0"),
            (b"TYER", b"\x002024"),
            (b"TDAT", b"\x002902"),
            (b"TPE1", b"\0A"),
            (b"TPE1", b"\0B"),
            (b"TXXX", b"\0EDITION\0X\0"),
            (b"WOAR", b"reference\0"),
            (b"APIC", b"\0image/png\0\x04\0"),
            (b"APIC", &apic),
        ],
    );
    tag.extend(index(false, true));
    let got = read(&tag, ".mp3").unwrap();
    assert_eq!(got.tags["title"], ["René"]);
    assert_eq!(got.tags["date"], ["2024-02-29"]);
    assert!(!got.tags.contains_key("tdat"));
    assert_eq!(got.tags["edition"], ["X"]);
    assert_eq!(got.tags["artist"], ["A", "B"]);
    assert_eq!(got.tags["artist_url"], ["reference"]);
    assert_eq!(got.tags["encoder"], ["Lavc63.1."]);
    assert_eq!(got.art.as_deref(), Some(PNG));
    assert_eq!(field(&got, "bits"), Value::Null);
    assert_eq!(
        field(&got, "duration"),
        ((4.0 * 1152.0 - 576.0 - 720.0) / 44100.0).into()
    );
}

#[test]
fn mp3_xing_v24_utf16_multi_value_and_synchsafe() {
    let mut uslt = b"\x01eng\xff\xfe\0\0\xff\xfe".to_vec();
    uslt.extend("[00:01.02]α\r\nβ".encode_utf16().flat_map(u16::to_le_bytes));
    let mut tag = id3(
        4,
        &[
            (b"USLT", &uslt),
            (b"TPE1", b"\x03A\0B\0"),
            (b"TIT2", b"\x02\x59\x1c"),
            (b"COMM", &[b"\x03eng\0".as_slice(), &[b'x'; 180]].concat()),
            (b"APIC", b"\0-->\0\x03\0reference"),
            (b"APIC", b"\x01image/jpeg\0\x03\xff\xfe\0\0\xff\xd8\xff\xe0"),
        ],
    );
    tag.extend(index(true, false));
    let got = read(&tag, ".mp3").unwrap();
    assert_eq!(got.tags["title"], ["夜"]);
    assert_eq!(got.tags["artist"], ["A", "B"]);
    assert_eq!(got.tags["lyrics"], ["[00:01.02]α\r\nβ"]);
    assert_eq!(got.tags["comment"], ["x".repeat(180)]);
    assert_eq!(got.art.as_deref(), Some(JPEG));
    assert_eq!(field(&got, "channels"), 1u32.into());
    assert_eq!(field(&got, "duration"), (4608.0 / 44100.0).into());
}

#[test]
fn mp3_rejects_bad_frames_and_inconsistent_counts() {
    let tag = id3(4, &[(b"TIT2", b"\x03Example")]);
    let header = index(false, true);
    for (index, value) in [
        (3, 2),
        (5, 128),
        (6, 128),
        (14, 128),
        (17, 127),
        (19, 1),
        (20, 7),
        (tag.len() - 1, 1),
    ] {
        let mut bad = tag.clone();
        bad[index] = value;
        bad.extend(&header);
        assert!(read(&bad, ".mp3").is_err());
    }
    for (index, bytes) in [
        (1, &[0xfa][..]),
        (2, &[0xfc]),
        (36, b"junk"),
        (40, &[0; 4]),
        (44, &[0; 4]),
        (44, &[255; 4]),
        (48, &[0; 4]),
        (177, &[255; 3]),
        (417, &[0; 4]),
        (420, &[0xc0]),
    ] {
        let mut bad = header.clone();
        bad[index..index + bytes.len()].copy_from_slice(bytes);
        assert!(read(&bad, ".mp3").is_err());
    }
    for bad in [
        b"\x03ab".as_slice(),
        b"\x03engmissing",
        b"\x03eng\0\xff",
        b"\x04eng\0x",
        b"\x01eng\0\0",
    ] {
        let mut data = id3(4, &[(b"USLT", bad)]);
        data.extend(&header);
        assert!(read(&data, ".mp3").is_err());
    }
    assert!(read(&header[..header.len() - 1], ".mp3").is_err());
}

fn ogg_page(flags: u8, seq: u32, samples: u64, lacing: &[u8], data: &[u8]) -> Vec<u8> {
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend(samples.to_le_bytes());
    page.extend(7u32.to_le_bytes());
    page.extend(seq.to_le_bytes());
    page.extend([0; 4]);
    page.push(lacing.len() as u8);
    page.extend(lacing);
    page.extend(data);
    page
}

#[test]
fn ogg_opus_split_comment_packet_cover_and_granule() {
    let header = b"OpusHead\x01\x02\x38\x01\x80\xbb\0\0\0\0\0";
    let mut file = ogg_page(2, 0, 0, &[19], header);
    let mut tags = b"OpusTags".to_vec();
    let pic = format!(
        "METADATA_BLOCK_PICTURE={}",
        crate::codec::base64(&picture(3, b"image/png", PNG))
    );
    let note = format!("COMMENT={}", "x".repeat(200));
    tags.extend(comments(&[
        b"ARTIST=A",
        b"artist=B",
        pic.as_bytes(),
        note.as_bytes(),
    ]));
    file.extend(ogg_page(0, 1, u64::MAX, &[255], &tags[..255]));
    let offset = file.len();
    file.extend(ogg_page(1, 2, 0, &[(tags.len() - 255) as u8], &tags[255..]));
    file.extend(ogg_page(4, 3, 48312, &[0], &[]));
    let got = read(&file, ".opus").unwrap();
    assert_eq!(field(&got, "codec"), "opus".into());
    assert_eq!(field(&got, "duration"), 1.0.into());
    assert_eq!(got.tags["artist"], ["A", "B"]);
    assert_eq!(got.art.as_deref(), Some(PNG));
    assert!(got.audio.get("pictures").is_none());
    assert!(read(&file[..file.len() - 1], ".opus").is_err());
    file[offset + 5] = 0;
    assert!(read(&file, ".ogg").is_err());
}

#[test]
fn ogg_vorbis_requires_framing() {
    let mut head = b"\x01vorbis\0\0\0\0\x01\x44\xac\0\0".to_vec();
    head.extend([0; 12]);
    head.extend([0xb8, 1]);
    let mut file = ogg_page(2, 0, 0, &[30], &head);
    let mut tags = b"\x03vorbis".to_vec();
    tags.extend(comments(&[b"TITLE=ABC"]));
    tags.push(1);
    file.extend(ogg_page(4, 1, 22050, &[tags.len() as u8], &tags));
    let got = read(&file, ".oga").unwrap();
    assert_eq!(got.tags["title"], ["ABC"]);
    assert_eq!(field(&got, "duration"), 0.5.into());
    *file.last_mut().unwrap() = 0;
    assert!(read(&file, ".oga").is_err());
}

#[test]
fn adts_header_lengths_and_id3() {
    let mut file = id3(3, &[(b"TIT2", b"\0A")]);
    file.extend([0xff, 0xf1, 0x50, 0x80, 1, 0x1f, 0xfc, 0]);
    let got = read(&file, ".aac").unwrap();
    assert_eq!(field(&got, "sample_rate"), 44100u32.into());
    assert_eq!(field(&got, "channels"), 2u32.into());
    assert_eq!(field(&got, "duration"), (1024.0 / 44100.0).into());
    assert_eq!(got.tags["title"], ["A"]);
    file.pop();
    assert!(read(&file, ".aac").is_err());
}

fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = ((data.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend(kind);
    out.extend(data);
    out
}

#[test]
fn aiff_extended_sample_rate_id3_and_bounds() {
    let mut file = b"FORM\0\0\0\0AIFFCOMM\0\0\0\x12\0\x02\0\0\0\x01\0\x10\x40\x0e\xac\x44".to_vec();
    file.extend([0; 6]);
    file.extend(b"SSND\0\0\0\x0c");
    file.extend([0; 12]);
    file.extend(b"NAME\0\0\0\x01A\0");
    let tag = id3(3, &[(b"TPE1", b"\0B")]);
    file.extend(b"ID3 ");
    file.extend((tag.len() as u32).to_be_bytes());
    file.extend(tag);
    let size = file.len() as u32 - 8;
    file[4..8].copy_from_slice(&size.to_be_bytes());
    let got = read(&file, ".aif").unwrap();
    assert_eq!(got.tags["title"], ["A"]);
    assert_eq!(got.tags["artist"], ["B"]);
    assert_eq!(field(&got, "codec"), "pcm_s16be".into());
    assert_eq!(field(&got, "sample_rate"), 44100u32.into());
    file[28] = 0xff;
    assert!(read(&file, ".aiff").is_err());
}

fn mp4(kind: &[u8; 4], config: Vec<u8>) -> Vec<u8> {
    let mut file = atom(b"ftyp", b"M4A \0\0\0\0isom");
    file.extend(atom(b"mdat", &[]));
    let mut entry = vec![0; 16];
    entry.extend(b"\0\x02\0\x10\0\0\0\0\xac\x44\0\0");
    entry.extend(config);
    let mut stsd = vec![0; 7];
    stsd.push(1);
    stsd.extend(atom(kind, &entry));
    let mut mdhd = vec![0; 12];
    mdhd.extend(44100u32.to_be_bytes());
    mdhd.extend(88200u32.to_be_bytes());
    let mut mdia = atom(b"mdhd", &mdhd);
    mdia.extend(atom(b"hdlr", b"\0\0\0\0\0\0\0\0soun"));
    mdia.extend(atom(b"minf", &atom(b"stbl", &atom(b"stsd", &stsd))));
    let mut movie = atom(b"trak", &atom(b"mdia", &mdia));
    let mut list = atom(b"\xa9nam", &atom(b"data", b"\0\0\0\x01\0\0\0\0Name"));
    list.extend(atom(
        b"trkn",
        &atom(b"data", b"\0\0\0\0\0\0\0\0\0\0\0\x02\0\x0a\0\0"),
    ));
    list.extend(atom(
        b"covr",
        &atom(b"data", &[b"\0\0\0\x0e\0\0\0\0".as_slice(), PNG].concat()),
    ));
    let mut meta = vec![0; 4];
    meta.extend(atom(b"ilst", &list));
    movie.extend(atom(b"udta", &atom(b"meta", &meta)));
    file.extend(atom(b"moov", &movie));
    file
}

#[test]
fn m4a_sample_description_and_tags() {
    // DecoderSpecificInfo declares mono AAC-LC, unlike the sample entry.
    let mut config = vec![0; 4];
    config.extend([3, 22, 0, 1, 0, 4, 17, 0x40]);
    config.extend([0; 12]);
    config.extend([5, 2, 0x12, 0x08]);
    let input = mp4(b"mp4a", atom(b"esds", &config));
    let got = read(&input, ".m4a").unwrap();
    assert_eq!(field(&got, "codec"), "aac".into());
    assert_eq!(field(&got, "channels"), 1u32.into());
    assert_eq!(field(&got, "duration"), 2.0.into());
    assert_eq!(got.tags["title"], ["Name"]);
    assert_eq!(got.tags["track"], ["2/10"]);
    assert_eq!(got.art.as_deref(), Some(PNG));
    for n in 0..input.len() {
        assert!(read(&input[..n], ".m4a").is_err());
    }
    config[5] = 127;
    assert!(read(&mp4(b"mp4a", atom(b"esds", &config)), ".m4a").is_err());
}

#[test]
fn alac_cookie_depth_and_rate() {
    let mut config = vec![0; 24];
    config[9] = 24;
    config[13] = 2;
    config.extend(96000u32.to_be_bytes());
    let input = mp4(b"alac", atom(b"alac", &config));
    let got = read(&input, ".alac").unwrap();
    assert_eq!(field(&got, "codec"), "alac".into());
    assert_eq!(field(&got, "sample_rate"), 96000u32.into());
    assert_eq!(field(&got, "bits"), 24u32.into());
}

fn ape_tags() -> Vec<u8> {
    let mut data = Vec::new();
    for (name, flags, value) in [
        ("Artist", 0u32, b"A\0B".as_slice()),
        ("Cover Art (Front)", 2, b"name\0\xff\xd8\xff\xe0"),
    ] {
        data.extend((value.len() as u32).to_le_bytes());
        data.extend(flags.to_le_bytes());
        data.extend(name.as_bytes());
        data.push(0);
        data.extend(value);
    }
    let size = data.len() as u32 + 32;
    data.extend(b"APETAGEX");
    data.extend(2000u32.to_le_bytes());
    data.extend(size.to_le_bytes());
    data.extend(2u32.to_le_bytes());
    data.extend([0; 12]);
    data
}

#[test]
fn ape_descriptor_duration_and_tail_tags() {
    let mut input = b"MAC \x8c\x0f\0\0".to_vec();
    for n in [52u32, 24, 0, 0, 0, 0, 0] {
        input.extend(n.to_le_bytes());
    }
    input.extend([0; 16]);
    input.extend([0; 4]);
    for n in [44100u32, 22050, 2] {
        input.extend(n.to_le_bytes());
    }
    input.extend([16, 0, 2, 0]);
    input.extend(44100u32.to_le_bytes());
    input.extend(ape_tags());
    let got = read(&input, ".ape").unwrap();
    assert_eq!(got.tags["artist"], ["A", "B"]);
    assert_eq!(got.art.as_deref(), Some(JPEG));
    assert_eq!(field(&got, "codec"), "ape".into());
    assert_eq!(field(&got, "duration"), 1.5.into());
    input[64..68].fill(0);
    assert!(read(&input, ".ape").is_err());
}

#[test]
fn wavpack_group_and_ape_footer_bounds() {
    let mut input = b"wvpk\x18\0\0\0\x10\x04\0\0".to_vec();
    for n in [96000u32, 0, 4096, (10 << 23) | 0x1802, 0] {
        input.extend(n.to_le_bytes());
    }
    input.extend(ape_tags());
    let got = read(&input, ".wv").unwrap();
    assert_eq!(got.tags["artist"], ["A", "B"]);
    assert_eq!(got.art.as_deref(), Some(JPEG));
    assert_eq!(field(&got, "codec"), "wavpack".into());
    assert_eq!(field(&got, "duration"), 2.0.into());
    assert_eq!(field(&got, "bits"), 24u32.into());
    let start = input.len() - 20;
    input[start..start + 4].fill(255);
    assert!(read(&input, ".wv").is_err());
}

#[test]
fn reject_mismatched_suffixes_and_playlists() {
    for suffix in [
        ".flac", ".wav", ".wave", ".mp3", ".aac", ".m4a", ".alac", ".aif", ".aiff", ".ogg", ".oga",
        ".opus", ".wv", ".ape", ".wma", ".m3u8", "",
    ] {
        assert!(read(b"#EXTM3U\nreference\n", suffix).is_err());
        if suffix != ".flac" {
            assert!(read(&flac(&[]), suffix).is_err());
        }
    }
}
