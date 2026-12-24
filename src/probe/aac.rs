//! ADTS with a consistent frequency and channel configuration. Count samples
//! using frame headers, skipping payloads even when the bit rate varies.
use super::*;

pub(super) const RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

pub(super) fn parse(mut source: Region<'_>, meta: Builder) -> Result<Metadata> {
    // ADTS has no aggregate sample count. Give headers a separate finite
    // budget (about 100 minutes of AAC-LC at 44.1 kHz).
    const MAX_FRAMES: usize = 262144;
    let mut format = None;
    let mut samples = 0u64;
    for i in 0..MAX_FRAMES {
        if i % 256 == 0 {
            meta.check_time()?;
        }
        let [sync, flags, config, hi, mid, lo, blocks] = source.read()?;
        require(sync == 0xff && flags & 0xf6 == 0xf0)?;
        let rate = *RATES.get(((config >> 2) & 15) as usize).ok_or("invalid")?;
        let channels = match ((config & 1) << 2) | (hi >> 6) {
            0 => return Err("invalid"), // in-band program configuration
            7 => 8,
            n => u32::from(n),
        };
        let current = (rate, channels, config >> 6);
        require(*format.get_or_insert(current) == current)?;
        let len = (u64::from(hi & 3) << 11) | (u64::from(mid) << 3) | u64::from(lo >> 5);
        require(len > if flags & 1 == 0 { 9 } else { 7 })?;
        source.skip(len - 7)?;
        samples += 1024 * u64::from(1 + (blocks & 3));
        if source.left() == 0 {
            return meta.finish("aac", rate, channels, None, samples as f64 / rate as f64);
        }
    }
    Err("invalid")
}
