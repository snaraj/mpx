//! Optional offline JFIF decoder. The caller verifies the publication,
//! exact source bytes, origin, approval and budget before invoking this
//! module and must recheck authority before storing or presenting pixels.
#![forbid(unsafe_code)]

mod jpeg;
mod profile;

#[cfg(test)]
mod tests;

pub use jpeg::Raster;

/// Ordinary JFIF only. Reject all embedded ICC profiles.
pub fn decode(encoded: &[u8], current: impl FnMut() -> bool) -> Result<Raster, &'static str> {
    jpeg::decode(encoded, current)
}

/// As above, with an additional independent policy check for a complete
/// embedded RGB profile. Do not authorize by name, sender-provided digest
/// or parsing success. Explicit approval cannot enable unsupported transforms.
/// An absent profile needs no callback. No labels or raw profile reach output.
pub fn decode_approved(
    encoded: &[u8],
    current: impl FnMut() -> bool,
    approve_profile: impl FnOnce(&[u8]) -> bool,
) -> Result<Raster, &'static str> {
    jpeg::decode_with_profile(encoded, current, |bytes| {
        if !approve_profile(bytes) {
            return None;
        }
        profile::compile(bytes)
    })
}

/// Only for a separately reviewed v2 profile with one legacy trailing byte.
/// Select this path before decoding. Never retry a strict refusal here.
/// Supply the complete independently approved profile, including that byte,
/// and separately authorize this ending for the exact same profile.
/// Untagged and ordinarily framed images are ineligible.
pub fn decode_legacy_v2(
    encoded: &[u8],
    current: impl FnMut() -> bool,
    approved_profile: &[u8],
    approve_padding: impl FnOnce(&[u8]) -> bool,
) -> Result<Raster, &'static str> {
    jpeg::decode_with_ending(encoded, current, jpeg::Ending::LegacyV2, |bytes| {
        if bytes != approved_profile || !approve_padding(bytes) {
            return None;
        }
        profile::compile(bytes)
    })
}
