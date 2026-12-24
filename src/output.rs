//! Opt-in macOS output. Only the private AUHAL instance has settable properties.
//! The decoder thread and Core Audio render thread share a bounded SPSC queue.
use crate::json::{object, Value};
use crate::Result;
use std::ffi::c_void;
use std::io::{self, Write};
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Source = (u32, u32, u32); // Hz, significant bits, channels
const IO: &str = "output_unavailable";
const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const OUTPUT: u32 = u32::from_be_bytes(*b"outp");
const PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLOAT: u32 = 1;
const SIGNED: u32 = 4;
const PACKED: u32 = 8;
const PLANAR: u32 = 32;

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Format {
    rate: f64,
    kind: u32,
    flags: u32,
    packet_bytes: u32,
    packet_frames: u32,
    frame_bytes: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

impl Format {
    fn client((rate, _, channels): Source) -> Self {
        Self {
            rate: rate.into(),
            kind: PCM,
            flags: FLOAT | PACKED,
            packet_bytes: channels * 4,
            packet_frames: 1,
            frame_bytes: channels * 4,
            channels,
            bits: 32,
            reserved: 0,
        }
    }

    fn compatible(self, (rate, bits, channels): Source) -> Result<()> {
        if self.rate != f64::from(rate) {
            return Err("rate_mismatch");
        }
        if self.channels != channels {
            return Err("channel_mismatch");
        }
        let precision = match self.flags & (FLOAT | SIGNED) {
            FLOAT if self.bits == 32 || self.bits == 64 => 24,
            SIGNED if self.bits <= 32 => self.bits,
            _ => 0,
        };
        let count = if self.flags & PLANAR == 0 {
            channels
        } else {
            1
        };
        if self.kind != PCM
            || self.packet_frames != 1
            || self.frame_bytes != self.packet_bytes
            || self.flags & !0x3f != 0
            || self.frame_bytes < self.bits.div_ceil(8) * count
            || precision < bits
        {
            return Err("unsupported_output_format");
        }
        Ok(())
    }

    fn report(self) -> Result<Value> {
        let encoding = match (self.kind, self.flags & (FLOAT | SIGNED)) {
            (PCM, FLOAT) => "float",
            (PCM, SIGNED) => "signed_integer",
            _ => "other",
        };
        Ok(object([
            ("rate_hz", number(self.rate)?),
            ("encoding", encoding.into()),
            ("bits", self.bits.into()),
            ("channels", self.channels.into()),
            ("bytes_per_frame", self.frame_bytes.into()),
            ("planar", (self.flags & PLANAR != 0).into()),
            ("flags", self.flags.into()),
        ]))
    }
}

fn number(value: f64) -> Result<Value> {
    if !value.is_finite() || value < 0.0 {
        return Err(IO);
    }
    Ok(Value::Num(value.to_string()))
}

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        id: u32,
        address: *const Address,
        n: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        id: u32,
        address: *const Address,
        n: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
}

fn status(code: i32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(IO)
    }
}

// Restrict FFI reads to initialized, plain C values with no invalid bit patterns.
trait Property: Copy + Default {}
impl Property for u32 {}
impl Property for f64 {}
impl Property for [f64; 2] {}
impl Property for Format {}

fn properties<T: Property>(id: u32, selector: &[u8; 4], scope: u32) -> Result<Vec<T>> {
    let addr = Address {
        selector: u32::from_be_bytes(*selector),
        scope,
        element: 0,
    };
    let mut bytes = 0;
    // SAFETY: no qualifiers. Query size first and reject oversized or partial arrays.
    unsafe {
        status(AudioObjectGetPropertyDataSize(
            id,
            &addr,
            0,
            ptr::null(),
            &mut bytes,
        ))?;
    }
    let n = bytes as usize / size_of::<T>();
    if !(1..=256).contains(&n) || n * size_of::<T>() != bytes as usize {
        return Err(IO);
    }
    let mut items = vec![T::default(); n];
    // SAFETY: items provides exactly the requested size and alignment.
    unsafe {
        status(AudioObjectGetPropertyData(
            id,
            &addr,
            0,
            ptr::null(),
            &mut bytes,
            items.as_mut_ptr().cast(),
        ))?;
    }
    if bytes as usize != n * size_of::<T>() {
        return Err(IO);
    }
    Ok(items)
}

fn property<T: Property>(id: u32, selector: &[u8; 4], scope: u32) -> Result<T> {
    match properties(id, selector, scope)?.as_slice() {
        [one] => Ok(*one),
        _ => Err("unsupported_stream_count"),
    }
}

fn default_output() -> Result<u32> {
    let id = property(1, b"dOut", GLOBAL)?;
    if id == 0 || property::<u32>(id, b"livn", GLOBAL)? != 1 {
        return Err(IO);
    }
    Ok(id)
}

pub fn info() -> Result<()> {
    let device = default_output()?;
    let mut streams = Vec::new();
    for stream in properties::<u32>(device, b"stm#", OUTPUT)? {
        streams.push(object([
            (
                "virtual",
                property::<Format>(stream, b"sfmt", GLOBAL)?.report()?,
            ),
            (
                "physical",
                property::<Format>(stream, b"pft ", GLOBAL)?.report()?,
            ),
        ]));
    }
    let range = |[lo, hi]: [f64; 2]| -> Result<Value> {
        if lo > hi {
            return Err(IO);
        }
        Ok(Value::Array(vec![number(lo)?, number(hi)?]))
    };
    let rates = properties::<[f64; 2]>(device, b"nsr#", GLOBAL)?
        .into_iter()
        .map(range)
        .collect::<Result<Vec<_>>>()?;
    let report = object([
        (
            "nominal_rate_hz",
            number(property(device, b"nsrt", GLOBAL)?)?,
        ),
        ("rate_ranges_hz", Value::Array(rates)),
        (
            "buffer_frames",
            property::<u32>(device, b"fsiz", GLOBAL)?.into(),
        ),
        (
            "buffer_range_frames",
            range(property(device, b"fsz#", GLOBAL)?)?,
        ),
        ("streams", Value::Array(streams)),
    ]);
    if default_output()? != device {
        return Err("output_changed");
    }
    println!("{}", report.stringify());
    Ok(())
}

#[derive(PartialEq)]
struct Route {
    device: u32,
    stream: u32,
    nominal: f64,
    virtual_format: Format,
    physical: Format,
    buffer: u32,
    latency: u64,
}

impl Route {
    fn read() -> Result<Self> {
        let device = default_output()?;
        let stream = property(device, b"stm#", OUTPUT)?;
        let latency = u64::from(property::<u32>(device, b"ltnc", OUTPUT)?)
            + u64::from(property::<u32>(device, b"saft", OUTPUT)?)
            + u64::from(property::<u32>(stream, b"ltnc", GLOBAL)?);
        Ok(Self {
            device,
            stream,
            nominal: property(device, b"nsrt", GLOBAL)?,
            virtual_format: property(stream, b"sfmt", GLOBAL)?,
            physical: property(stream, b"pft ", GLOBAL)?,
            buffer: property(device, b"fsiz", GLOBAL)?,
            latency,
        })
    }

    fn check(&self, source: Source) -> Result<()> {
        let (rate, bits, channels) = source;
        if !(8000..=384000).contains(&rate)
            || !(4..=24).contains(&bits)
            || !(1..=2).contains(&channels)
        {
            return Err("unsupported_source_format");
        }
        if self.nominal != f64::from(rate) {
            return Err("rate_mismatch");
        }
        self.virtual_format.compatible(source)?;
        self.physical.compatible(source)?;
        if !(1..=16384).contains(&self.buffer) || self.latency > u64::from(rate) * 5 {
            return Err("unsupported_latency");
        }
        Ok(())
    }
}

const CAP: usize = 1 << 17;
const UNDERRUN: u32 = 1;
const INVALID_BUFFER: u32 = 2;
const DISCONTINUITY: u32 = 3;

// Each slot holds one complete interleaved frame (two f32 bit patterns at most).
// Release/acquire on the cursors publishes a batch and then retires it. Only
// Core Audio consumes frames. It never waits, locks, allocates, or does I/O.
struct Pipe {
    slots: Box<[AtomicU64]>,
    channels: usize,
    head: AtomicU64,
    tail: AtomicU64,
    eof: AtomicBool,
    silence: AtomicU64,
    failure: AtomicU32,
    next_time: AtomicU64,
}

impl Pipe {
    fn new(channels: u32, capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| AtomicU64::new(0)).collect(),
            channels: channels as usize,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            eof: AtomicBool::new(false),
            silence: AtomicU64::new(0),
            failure: AtomicU32::new(0),
            next_time: AtomicU64::new(f64::NAN.to_bits()),
        }
    }
    fn check(&self) -> Result<()> {
        match self.failure.load(Acquire) {
            0 => Ok(()),
            UNDERRUN => Err("output_underrun"),
            DISCONTINUITY => Err("output_discontinuity"),
            _ => Err("output_buffer"),
        }
    }
    fn render(&self, frames: usize, time: Option<f64>, mut put: impl FnMut(usize, u32)) {
        if let Some(time) = time {
            let expected = f64::from_bits(
                self.next_time
                    .swap((time + frames as f64).to_bits(), Relaxed),
            );
            if !time.is_finite() || (!expected.is_nan() && time != expected) {
                self.failure.store(DISCONTINUITY, Release);
            }
        } else {
            // A missing sample timestamp breaks the comparison chain.
            self.next_time.store(f64::NAN.to_bits(), Relaxed);
        }
        let end = self.eof.load(Acquire);
        let head = self.head.load(Relaxed);
        let available = self.tail.load(Acquire) - head;
        if available < frames as u64 && !end {
            self.failure.store(UNDERRUN, Release);
        }
        let count = if self.failure.load(Acquire) == 0 {
            frames.min(available as usize)
        } else {
            0
        };
        for i in 0..count {
            let pair = self.slots[(head as usize + i) % self.slots.len()].load(Relaxed);
            put(i * self.channels, pair as u32);
            if self.channels == 2 {
                put(i * 2 + 1, (pair >> 32) as u32);
            }
        }
        for i in count * self.channels..frames * self.channels {
            put(i, 0);
        }
        self.head.store(head + count as u64, Release);
        if end && count < frames {
            self.silence.fetch_add((frames - count) as u64, Release);
        }
    }
}

// Sign-extended, right-aligned little-endian samples. Multiplication by an
// exact power of two preserves every source bit through 24-bit PCM.
fn sample(bytes: &[u8], bits: u32) -> Result<u32> {
    let mut raw = [if bytes[bytes.len() - 1] & 128 != 0 {
        255
    } else {
        0
    }; 4];
    raw[..bytes.len()].copy_from_slice(bytes);
    let n = i32::from_le_bytes(raw);
    let scale = 1i32 << (bits - 1);
    if !(-scale..scale).contains(&n) {
        return Err("invalid_pcm");
    }
    Ok(((n as f32) / (scale as f32)).to_bits())
}

// The writer runs on the calling thread. Flushes between files never signal
// EOF. A short playlist can be entirely queued before the unit starts.
struct Feed<'a, F> {
    pipe: &'a Pipe,
    bits: u32,
    partial: [u8; 6],
    filled: usize,
    drive: F,
    error: Option<&'static str>,
}

impl<'a, F: FnMut() -> Result<()>> Feed<'a, F> {
    fn new(pipe: &'a Pipe, bits: u32, drive: F) -> Self {
        Self {
            pipe,
            bits,
            partial: [0; 6],
            filled: 0,
            drive,
            error: None,
        }
    }

    fn push(&mut self, mut input: &[u8]) -> Result<()> {
        let width = self.bits.div_ceil(8) as usize;
        let stride = width * self.pipe.channels;
        let capacity = self.pipe.slots.len();
        let mut tail = self.pipe.tail.load(Relaxed);
        while !input.is_empty() {
            self.pipe.check()?;
            let free = capacity - (tail - self.pipe.head.load(Acquire)) as usize;
            if free == 0 {
                (self.drive)()?;
                continue;
            }
            for _ in 0..free {
                let n = input.len().min(stride - self.filled);
                self.partial[self.filled..self.filled + n].copy_from_slice(&input[..n]);
                self.filled += n;
                input = &input[n..];
                if self.filled < stride {
                    break;
                }
                self.filled = 0;
                let mut pair = u64::from(sample(&self.partial[..width], self.bits)?);
                if self.pipe.channels == 2 {
                    pair |= u64::from(sample(&self.partial[width..stride], self.bits)?) << 32;
                }
                self.pipe.slots[tail as usize % capacity].store(pair, Relaxed);
                tail += 1;
                if input.is_empty() {
                    break;
                }
            }
            self.pipe.tail.store(tail, Release);
        }
        Ok(())
    }

    fn finish(&mut self, frames: Result<u64>, drain: u64) -> Result<u64> {
        if let Some(err) = self.error {
            return Err(err);
        }
        let frames = frames?;
        if frames == 0 || self.filled != 0 || frames != self.pipe.tail.load(Acquire) {
            return Err("invalid_pcm");
        }
        self.pipe.eof.store(true, Release);
        while self.pipe.silence.load(Acquire) < drain {
            self.pipe.check()?;
            (self.drive)()?;
        }
        self.pipe.check()?;
        Ok(frames)
    }
}

impl<F: FnMut() -> Result<()>> Write for Feed<'_, F> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if let Some(err) = self.error {
            return Err(io::Error::other(err));
        }
        if let Err(err) = self.push(input) {
            self.error = Some(err);
            return Err(io::Error::other(err));
        }
        Ok(input.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type UnitPtr = *mut c_void;
#[repr(C)]
struct Component {
    kind: u32,
    subtype: u32,
    maker: u32,
    flags: u32,
    mask: u32,
}
#[repr(C)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *mut u32,
}
#[repr(C)]
struct BufferList {
    count: u32,
    first: Buffer,
}
#[repr(C)]
struct Timestamp {
    sample: f64,
    host: u64,
    scalar: f64,
    clock: u64,
    smpte: [u32; 6],
    flags: u32,
    reserved: u32,
}
#[repr(C)]
struct Callback {
    render: unsafe extern "C" fn(
        *mut c_void,
        *mut u32,
        *const Timestamp,
        u32,
        u32,
        *mut BufferList,
    ) -> i32,
    context: *mut c_void,
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioComponentFindNext(prev: UnitPtr, desc: *const Component) -> UnitPtr;
    fn AudioComponentInstanceNew(component: UnitPtr, unit: *mut UnitPtr) -> i32;
    fn AudioComponentInstanceDispose(unit: UnitPtr) -> i32;
    fn AudioUnitSetProperty(
        unit: UnitPtr,
        property: u32,
        scope: u32,
        bus: u32,
        data: *const c_void,
        bytes: u32,
    ) -> i32;
    fn AudioUnitGetProperty(
        unit: UnitPtr,
        property: u32,
        scope: u32,
        bus: u32,
        data: *mut c_void,
        bytes: *mut u32,
    ) -> i32;
    fn AudioUnitInitialize(unit: UnitPtr) -> i32;
    fn AudioUnitUninitialize(unit: UnitPtr) -> i32;
    fn AudioOutputUnitStart(unit: UnitPtr) -> i32;
    fn AudioOutputUnitStop(unit: UnitPtr) -> i32;
}

// SAFETY: AUHAL serializes output renders for bus 0. The owning unit retains
// the Pipe through disposal. Only the first (interleaved) buffer is accepted.
unsafe extern "C" fn render(
    context: *mut c_void,
    _flags: *mut u32,
    stamp: *const Timestamp,
    bus: u32,
    frames: u32,
    list: *mut BufferList,
) -> i32 {
    let pipe = unsafe { &*context.cast::<Pipe>() };
    let bad = || {
        pipe.failure.store(INVALID_BUFFER, Release);
        -50
    };
    if frames == 0 {
        return 0;
    }
    if bus != 0 || frames > 16384 || list.is_null() || unsafe { (*list).count } != 1 {
        return bad();
    }
    let buf = unsafe { &(*list).first };
    if buf.channels as usize != pipe.channels
        || buf.data.is_null()
        || buf.bytes < frames * 4 * buf.channels
    {
        return bad();
    }
    let time = if !stamp.is_null() && unsafe { (*stamp).flags } & 1 != 0 {
        Some(unsafe { (*stamp).sample })
    } else {
        None
    };
    // SAFETY: the checked AU buffer spans frames * channels writable words.
    pipe.render(frames as usize, time, |i, word| unsafe {
        buf.data.add(i).write_unaligned(word)
    });
    0
}

const CURRENT_DEVICE: u32 = 2000;
const STREAM_FORMAT: u32 = 8;
const SET_RENDER: u32 = 23;
const INPUT_SCOPE: u32 = 1;
const OUTPUT_SCOPE: u32 = 2;

struct Unit {
    raw: UnitPtr,
    pipe: Arc<Pipe>,
    initialized: bool,
    started: bool,
}

impl Unit {
    fn open(route: &Route, source: Source, pipe: Arc<Pipe>) -> Result<Self> {
        let desc = Component {
            kind: u32::from_be_bytes(*b"auou"),
            subtype: u32::from_be_bytes(*b"ahal"),
            maker: u32::from_be_bytes(*b"appl"),
            flags: 0,
            mask: 0,
        };
        let mut raw = ptr::null_mut();
        // SAFETY: both descriptors live across the synchronous calls. The
        // Apple HAL output unit defaults to output enabled and input disabled.
        unsafe {
            let component = AudioComponentFindNext(ptr::null_mut(), &desc);
            if component.is_null() {
                return Err(IO);
            }
            status(AudioComponentInstanceNew(component, &mut raw))?;
        }
        if raw.is_null() {
            return Err(IO);
        }
        let mut unit = Self {
            raw,
            pipe,
            initialized: false,
            started: false,
        };
        let callback = Callback {
            render,
            context: Arc::as_ptr(&unit.pipe).cast_mut().cast(),
        };
        // Set only the private unit's device binding and client-side properties.
        // Never set the output-side format or any AudioObject property.
        unit.set(CURRENT_DEVICE, 0, &route.device)?;
        unit.set(STREAM_FORMAT, INPUT_SCOPE, &Format::client(source))?;
        unit.set(SET_RENDER, INPUT_SCOPE, &callback)?;
        // SAFETY: unit owns a configured instance and the callback context.
        status(unsafe { AudioUnitInitialize(raw) })?;
        unit.initialized = true;
        unit.verify(route, source)?;
        Ok(unit)
    }

    fn set<T>(&self, property: u32, scope: u32, value: &T) -> Result<()> {
        // SAFETY: callers supply the matching C types for these three properties.
        status(unsafe {
            AudioUnitSetProperty(
                self.raw,
                property,
                scope,
                0,
                ptr::from_ref(value).cast(),
                size_of::<T>() as u32,
            )
        })
    }

    fn get<T: Property>(&self, property: u32, scope: u32) -> Result<T> {
        let mut bytes = size_of::<T>() as u32;
        let mut value = T::default();
        // SAFETY: initialized C value and in/out capacity for a single property.
        status(unsafe {
            AudioUnitGetProperty(
                self.raw,
                property,
                scope,
                0,
                ptr::from_mut(&mut value).cast(),
                &mut bytes,
            )
        })?;
        if bytes as usize != size_of::<T>() {
            return Err(IO);
        }
        Ok(value)
    }

    fn verify(&self, route: &Route, source: Source) -> Result<()> {
        if Route::read()? != *route
            || self.get::<u32>(CURRENT_DEVICE, 0)? != route.device
            || self.get::<Format>(STREAM_FORMAT, INPUT_SCOPE)? != Format::client(source)
        {
            return Err("output_changed");
        }
        self.get::<Format>(STREAM_FORMAT, OUTPUT_SCOPE)?
            .compatible(source)
    }

    fn stop(&mut self) -> Result<()> {
        if self.started {
            // SAFETY: paired with a successful start on this unit.
            status(unsafe { AudioOutputUnitStop(self.raw) })?;
            self.started = false;
        }
        Ok(())
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        let _ = self.stop();
        // SAFETY: this is the unique owner. Keep the callback context alive
        // until disposal returns, even on a failed initialization or start.
        unsafe {
            if self.initialized {
                AudioUnitUninitialize(self.raw);
            }
            if AudioComponentInstanceDispose(self.raw) != 0 {
                // A failed disposal cannot prove the callback is detached.
                std::mem::forget(Arc::clone(&self.pipe));
            }
        }
    }
}

pub fn play(paths: &[PathBuf]) -> Result<()> {
    let first = paths.first().ok_or("invalid")?;
    let source = crate::continuous::format(first)?;
    for path in &paths[1..] {
        if crate::continuous::format(path)? != source {
            return Err("mixed_formats");
        }
    }
    let route = Route::read()?;
    route.check(source)?;
    let pipe = Arc::new(Pipe::new(source.2, CAP));
    let mut unit = Unit::open(&route, source, Arc::clone(&pipe))?;
    let mut checked = Instant::now();
    let mut progress = checked;
    let mut previous = (0, 0);
    let mut writer = Feed::new(&pipe, source.1, || {
        if !unit.started {
            unit.verify(&route, source)?;
            // SAFETY: verified, initialized output unit with a primed queue.
            status(unsafe { AudioOutputUnitStart(unit.raw) })?;
            unit.started = true;
            progress = Instant::now();
        }
        if checked.elapsed() >= Duration::from_millis(100) {
            unit.verify(&route, source)?;
            checked = Instant::now();
        }
        let position = (pipe.head.load(Acquire), pipe.silence.load(Acquire));
        if position != previous {
            previous = position;
            progress = Instant::now();
        } else if progress.elapsed() > Duration::from_secs(5) {
            return Err("output_stalled");
        }
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
    });
    let result = crate::continuous::stream_matching(paths, &mut writer, source);
    // Wait in rendered frames, not a guessed wall-clock sleep. Leave room
    // for both hardware latencies, safety offset and outstanding HAL buffers.
    let drain = route.latency + 2 * u64::from(route.buffer) + u64::from(source.0) / 10;
    let frames = writer.finish(result, drain)?;
    unit.stop()?;
    pipe.check()?;
    unit.verify(&route, source)?;
    eprintln!("{{\"event\":\"native_complete\",\"frames\":{frames},\"rate_hz\":{},\"bits\":{},\"channels\":{},\"exclusive\":false}}",source.0,source.1,source.2);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_current_rate_channel_count_and_precision_on_both_sides() {
        let source = (48000, 24, 2);
        let virtual_format = Format::client(source);
        let mut route = Route {
            device: 1,
            stream: 2,
            nominal: 48000.,
            virtual_format,
            physical: Format {
                flags: SIGNED | 0x10,
                bits: 24,
                ..virtual_format
            },
            buffer: 512,
            latency: 0,
        };
        assert_eq!(route.check(source), Ok(()));
        assert_eq!(route.check((44100, 24, 2)), Err("rate_mismatch"));
        assert_eq!(route.check((48000, 24, 1)), Err("channel_mismatch"));
        assert_eq!(
            route.check((48000, 32, 2)),
            Err("unsupported_source_format")
        );
        route.physical.bits = 16;
        assert_eq!(route.check(source), Err("unsupported_output_format"));
        assert_eq!(route.check((48000, 16, 2)), Ok(()));
        route.physical.rate = 44100.;
        assert_eq!(route.check((48000, 16, 2)), Err("rate_mismatch"));
        route.physical = virtual_format;
        route.virtual_format.kind = 0;
        assert_eq!(route.check(source), Err("unsupported_output_format"));
        route.virtual_format = virtual_format;
        route.virtual_format.rate = 44100.;
        assert_eq!(route.check(source), Err("rate_mismatch"));
    }

    #[test]
    fn normalized_samples_round_trip_signed_low_bits() {
        for bits in 4u32..=24 {
            let scale = 1i32 << (bits - 1);
            let check = |n: i32| {
                let bits_out = sample(&n.to_le_bytes()[..bits.div_ceil(8) as usize], bits).unwrap();
                assert_eq!(f32::from_bits(bits_out) * (scale as f32), n as f32);
            };
            for n in [-scale, -scale + 1, -1, 0, 1, scale - 2, scale - 1] {
                check(n);
            }
            if bits == 16 {
                for n in -scale..scale {
                    check(n);
                }
            }
        }
        assert_eq!(sample(&[0, 0, 8], 20), Err("invalid_pcm"));
    }

    #[test]
    fn one_queue_spans_odd_writes_file_flushes_wrap_and_partial_final_callback() {
        let pipe = Pipe::new(2, 5);
        let mut output = Vec::new();
        let mut tick = 0.;
        let mut writer = Feed::new(&pipe, 24, || {
            pipe.render(3, Some(tick), |_, v| {
                output.push((f32::from_bits(v) * 8388608.) as i32)
            });
            tick += 3.;
            Ok(())
        });
        // Each stereo frame has distinguishable channel values. The first
        // boundary falls inside the first callback and the second crosses wrap.
        let frames = [
            (-8388608i32, 8388607i32),
            (-1, 0),
            (1, -2),
            (98765, -1234),
            (17, 42),
            (7, 8),
            (9, 10),
            (11, 12),
        ];
        for part in [&frames[..2], &frames[2..7], &frames[7..]] {
            for &(l, r) in part {
                for byte in l.to_le_bytes()[..3].iter().chain(&r.to_le_bytes()[..3]) {
                    writer.write_all(&[*byte]).unwrap();
                }
            }
            writer.flush().unwrap();
            assert!(!pipe.eof.load(Acquire));
        }
        assert_eq!(writer.finish(Ok(8), 4), Ok(8));
        assert_eq!(pipe.head.load(Acquire), 8);
        assert_eq!(pipe.silence.load(Acquire), 4);
        assert_eq!(
            &output[..16],
            frames.iter().flat_map(|&(l, r)| [l, r]).collect::<Vec<_>>()
        );
        assert_eq!(&output[16..], &[0; 8]);
    }

    #[test]
    fn short_input_invalid_count_and_decode_failure_do_not_start_output() {
        for (data, result, expected) in [
            (&[1u8][..], Ok(1), "invalid_pcm"),
            (&[1, 0][..], Ok(2), "invalid_pcm"),
            (&[1, 0][..], Err("invalid"), "invalid"),
            (&[][..], Ok(0), "invalid_pcm"),
        ] {
            let pipe = Pipe::new(1, 4);
            let mut writer = Feed::new(&pipe, 16, || panic!("unvalidated output"));
            writer.write_all(data).unwrap();
            assert_eq!(writer.finish(result, 1), Err(expected));
        }
        let pipe = Pipe::new(1, 1);
        let mut writer = Feed::new(&pipe, 16, || Err("output_changed"));
        assert!(writer.write_all(&[1, 0, 2, 0]).is_err());
        assert_eq!(writer.finish(Err("unavailable"), 1), Err("output_changed"));
    }

    #[test]
    fn silence_is_only_successful_after_eof_and_discontinuities_fail() {
        let pipe = Pipe::new(1, 4);
        let mut values = [99; 3];
        pipe.render(3, None, |i, v| values[i] = v);
        assert_eq!(pipe.check(), Err("output_underrun"));
        assert_eq!(values, [0; 3]);
        let pipe = Pipe::new(1, 4);
        pipe.eof.store(true, Release);
        pipe.render(2, Some(11.), |_, _| {});
        pipe.render(2, None, |_, _| {});
        pipe.render(2, Some(15.), |_, _| {});
        assert_eq!(pipe.check(), Ok(()));
        pipe.render(2, Some(18.), |_, _| {});
        assert_eq!(pipe.check(), Err("output_discontinuity"));
    }

    #[test]
    fn callback_checks_interleaved_buffer_bounds_without_opening_a_device() {
        assert_eq!(size_of::<Format>(), 40);
        assert_eq!(size_of::<Timestamp>(), 64);
        let pipe = Pipe::new(1, 4);
        let mut writer = Feed::new(&pipe, 16, || panic!());
        writer.write_all(&[0, 128, 1, 0]).unwrap();
        pipe.eof.store(true, Release);
        let mut out = [77u32; 4];
        let mut list = BufferList {
            count: 1,
            first: Buffer {
                channels: 1,
                bytes: 12,
                data: out.as_mut_ptr(),
            },
        };
        let invoke = |list: &mut BufferList| {
            // SAFETY: all arguments are synthetic, valid through this synchronous call.
            unsafe {
                render(
                    ptr::from_ref(&pipe).cast_mut().cast(),
                    ptr::null_mut(),
                    ptr::null(),
                    0,
                    3,
                    list,
                )
            }
        };
        assert_eq!(invoke(&mut list), 0);
        assert_eq!(out, [(-1f32).to_bits(), (1f32 / 32768.).to_bits(), 0, 77]);
        list.first.bytes = 8;
        assert_ne!(invoke(&mut list), 0);
        assert_eq!(pipe.check(), Err("output_buffer"));
    }
}
