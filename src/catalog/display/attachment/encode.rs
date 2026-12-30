// Private in-process helper. Invoke only while committing an approved page.
// Zero denotes no album mapping. Correlation never supplies authority.
#![forbid(unsafe_code)]
fn header(visit: &str, kind: u8) -> Option<Vec<u8>> {
    if visit.len() != 32
        || !visit
            .bytes()
            .all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase())
    {
        return None;
    }
    let mut out = vec![0; 48];
    out[..5].copy_from_slice(b"MPXD\x01");
    out[5] = kind;
    out[16..48].copy_from_slice(visit.as_bytes());
    Some(out)
}
pub fn retire(visit: &str) -> Option<Vec<u8>> {
    header(visit, 2)
}
pub fn row(
    visit: &str,
    slot: usize,
    count: usize,
    members: Option<u16>,
    doc: &str,
    pixels: Option<&[u8]>,
) -> Option<Vec<u8>> {
    if !(1..=16).contains(&count)
        || slot >= count
        || !(1..=32768).contains(&doc.len())
        || pixels.is_some_and(|b| b.is_empty() || b.len() > 49152 || b.len() % 3 != 0)
        || members.is_some_and(|mask| {
            pixels.is_none() || mask & (1 << slot) == 0 || u32::from(mask) >> count != 0
        })
    {
        return None;
    }
    let data = pixels.unwrap_or_default();
    let mut out = header(visit, 1)?;
    out[6] = slot as u8;
    out[7] = count as u8;
    out[8..10].copy_from_slice(&members.unwrap_or(0).to_be_bytes());
    out[10..12].copy_from_slice(&(doc.len() as u16).to_be_bytes());
    out[12..14].copy_from_slice(&(data.len() as u16).to_be_bytes());
    out.reserve_exact(doc.len() + data.len());
    out.extend_from_slice(doc.as_bytes());
    out.extend_from_slice(data);
    Some(out)
}
