//! A low-latency output straight on Core Audio: the default output AudioUnit (AUHAL), the layer
//! Web Audio and DJ software use. Rune's `AudioOutput` runs on an AudioQueue with three buffers
//! (about 70 ms from render to speaker here), so a jump was heard, and shown, that much late.
//! The unit calls `render` on Core Audio's I/O thread for each hardware buffer (512 frames, about
//! 12 ms) and resamples to the device rate itself.
//!
//! Where the song is: each callback says when its first frame will be presented (host time), so
//! the frame heard now is computed from the latest one plus the device's own latency.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

type OSStatus = i32;
type AudioUnit = *mut c_void;
type AudioComponent = *mut c_void;

#[repr(C)]
struct AudioComponentDescription {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
struct SmpteTime {
    subframes: i16,
    subframe_divisor: i16,
    counter: u32,
    kind: u32,
    flags: u32,
    hours: i16,
    minutes: i16,
    seconds: i16,
    frames: i16,
}

#[repr(C)]
struct AudioTimeStamp {
    sample_time: f64,
    host_time: u64,
    rate_scalar: f64,
    word_clock_time: u64,
    smpte_time: SmpteTime,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; 1],
}

type RenderProc =
    unsafe extern "C" fn(*mut c_void, *mut u32, *const AudioTimeStamp, u32, u32, *mut AudioBufferList) -> OSStatus;

#[repr(C)]
struct AURenderCallbackStruct {
    input_proc: RenderProc,
    input_proc_ref_con: *mut c_void,
}

#[repr(C)]
struct AudioObjectPropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(component: AudioComponent, desc: *const AudioComponentDescription) -> AudioComponent;
    fn AudioComponentInstanceNew(component: AudioComponent, out: *mut AudioUnit) -> OSStatus;
    fn AudioComponentInstanceDispose(unit: AudioUnit) -> OSStatus;
    fn AudioUnitSetProperty(unit: AudioUnit, id: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> OSStatus;
    fn AudioUnitGetProperty(unit: AudioUnit, id: u32, scope: u32, element: u32, data: *mut c_void, size: *mut u32) -> OSStatus;
    fn AudioUnitInitialize(unit: AudioUnit) -> OSStatus;
    fn AudioUnitUninitialize(unit: AudioUnit) -> OSStatus;
    fn AudioOutputUnitStart(unit: AudioUnit) -> OSStatus;
    fn AudioOutputUnitStop(unit: AudioUnit) -> OSStatus;
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const AudioObjectPropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const TYPE_OUTPUT: u32 = fourcc(b"auou");
const SUBTYPE_DEFAULT_OUTPUT: u32 = fourcc(b"def ");
const MANUFACTURER_APPLE: u32 = fourcc(b"appl");
const PROP_STREAM_FORMAT: u32 = 8;
const PROP_SET_RENDER_CALLBACK: u32 = 23;
const PROP_CURRENT_DEVICE: u32 = 2000;
const SCOPE_GLOBAL: u32 = 0;
const SCOPE_INPUT: u32 = 1;
const FORMAT_LPCM: u32 = fourcc(b"lpcm");
const FLAG_FLOAT: u32 = 1;
const FLAG_PACKED: u32 = 1 << 3;
const DEVICE_LATENCY: u32 = fourcc(b"ltnc");
const DEVICE_SAFETY_OFFSET: u32 = fourcc(b"saft");
const DEVICE_BUFFER_FRAMES: u32 = fourcc(b"fsiz");
const DEVICE_NOMINAL_RATE: u32 = fourcc(b"nsrt");
const OBJECT_SCOPE_OUTPUT: u32 = fourcc(b"outp");

fn host_seconds(ticks: u64) -> f64 {
    static SCALE: OnceLock<f64> = OnceLock::new();
    let scale = *SCALE.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
        unsafe { mach_timebase_info(&mut info) };
        if info.denom == 0 { 1e-9 } else { f64::from(info.numer) / f64::from(info.denom) * 1e-9 }
    });
    ticks as f64 * scale
}

pub fn now_seconds() -> f64 {
    host_seconds(unsafe { mach_absolute_time() })
}

/// What the output renders from: given a buffer of interleaved stereo frames and the stream
/// frame its first frame is, fills it.
pub trait Source: Send + Sync + 'static {
    fn render(&self, buf: &mut [f32], first_frame: u64);
}

struct Callback {
    source: Arc<dyn Source>,
    /// Stream frames rendered so far.
    frames: AtomicU64,
    /// The latest buffer: its first stream frame, and when (host seconds, as f64 bits) that frame
    /// is presented to the device.
    last_frame: AtomicU64,
    last_time: AtomicU64,
    gain: AtomicU32,
}

unsafe extern "C" fn render_proc(
    ref_con: *mut c_void,
    _flags: *mut u32,
    stamp: *const AudioTimeStamp,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> OSStatus {
    let cb = unsafe { &*(ref_con as *const Callback) };
    let list = unsafe { &mut *data };
    let buf = &mut list.buffers[0];
    let n = frames as usize;
    let out = unsafe { std::slice::from_raw_parts_mut(buf.data as *mut f32, n * 2) };
    let first = cb.frames.fetch_add(u64::from(frames), Ordering::Relaxed);
    cb.source.render(out, first);
    let gain = f32::from_bits(cb.gain.load(Ordering::Relaxed));
    if gain != 1.0 {
        for v in out.iter_mut() {
            *v *= gain;
        }
    }
    if !stamp.is_null() {
        let host = unsafe { (*stamp).host_time };
        if host != 0 {
            cb.last_time.store(host_seconds(host).to_bits(), Ordering::Relaxed);
            cb.last_frame.store(first, Ordering::Release);
        }
    }
    0
}

pub struct Output {
    unit: AudioUnit,
    cb: *const Callback,
    pub rate: u32,
    /// From presentation to the speaker, seconds.
    latency: f64,
    pub buffer_frames: u32,
    running: bool,
}

// The unit and callback are used from the UI thread only; the callback data it shares with
// Core Audio's thread is atomics and an Arc'd source.
unsafe impl Send for Output {}

impl Output {
    pub fn open(rate: u32, source: Arc<dyn Source>) -> Result<Output, String> {
        let desc = AudioComponentDescription {
            component_type: TYPE_OUTPUT,
            component_sub_type: SUBTYPE_DEFAULT_OUTPUT,
            component_manufacturer: MANUFACTURER_APPLE,
            component_flags: 0,
            component_flags_mask: 0,
        };
        let comp = unsafe { AudioComponentFindNext(std::ptr::null_mut(), &desc) };
        if comp.is_null() {
            return Err("no default output".into());
        }
        let mut unit: AudioUnit = std::ptr::null_mut();
        check(unsafe { AudioComponentInstanceNew(comp, &mut unit) }, "AudioComponentInstanceNew")?;
        let cb = Box::into_raw(Box::new(Callback {
            source,
            frames: AtomicU64::new(0),
            last_frame: AtomicU64::new(0),
            last_time: AtomicU64::new(0),
            gain: AtomicU32::new(1.0f32.to_bits()),
        }));
        let mut out = Output { unit, cb, rate, latency: 0.0, buffer_frames: 0, running: false };
        let fmt = AudioStreamBasicDescription {
            sample_rate: f64::from(rate),
            format_id: FORMAT_LPCM,
            format_flags: FLAG_FLOAT | FLAG_PACKED,
            bytes_per_packet: 8,
            frames_per_packet: 1,
            bytes_per_frame: 8,
            channels_per_frame: 2,
            bits_per_channel: 32,
            reserved: 0,
        };
        check(
            unsafe { AudioUnitSetProperty(unit, PROP_STREAM_FORMAT, SCOPE_INPUT, 0, (&raw const fmt).cast(), size_of::<AudioStreamBasicDescription>() as u32) },
            "stream format",
        )?;
        let rcb = AURenderCallbackStruct { input_proc: render_proc, input_proc_ref_con: cb as *mut c_void };
        check(
            unsafe { AudioUnitSetProperty(unit, PROP_SET_RENDER_CALLBACK, SCOPE_INPUT, 0, (&raw const rcb).cast(), size_of::<AURenderCallbackStruct>() as u32) },
            "render callback",
        )?;
        check(unsafe { AudioUnitInitialize(unit) }, "AudioUnitInitialize")?;
        out.measure_latency();
        out.start();
        Ok(out)
    }

    fn measure_latency(&mut self) {
        let mut device: u32 = 0;
        let mut size = 4u32;
        let status = unsafe { AudioUnitGetProperty(self.unit, PROP_CURRENT_DEVICE, SCOPE_GLOBAL, 0, (&raw mut device).cast(), &mut size) };
        if status != 0 || device == 0 {
            return;
        }
        let get = |selector: u32, scope: u32| -> Option<u32> {
            let addr = AudioObjectPropertyAddress { selector, scope, element: 0 };
            let mut v: u32 = 0;
            let mut size = 4u32;
            let s = unsafe { AudioObjectGetPropertyData(device, &addr, 0, std::ptr::null(), &mut size, (&raw mut v).cast()) };
            (s == 0).then_some(v)
        };
        let rate = {
            let addr = AudioObjectPropertyAddress { selector: DEVICE_NOMINAL_RATE, scope: SCOPE_GLOBAL_OBJ, element: 0 };
            let mut v: f64 = 0.0;
            let mut size = 8u32;
            let s = unsafe { AudioObjectGetPropertyData(device, &addr, 0, std::ptr::null(), &mut size, (&raw mut v).cast()) };
            if s == 0 && v > 0.0 { v } else { f64::from(self.rate) }
        };
        let latency = get(DEVICE_LATENCY, OBJECT_SCOPE_OUTPUT).unwrap_or(0);
        let safety = get(DEVICE_SAFETY_OFFSET, OBJECT_SCOPE_OUTPUT).unwrap_or(0);
        self.buffer_frames = get(DEVICE_BUFFER_FRAMES, SCOPE_GLOBAL_OBJ).unwrap_or(0);
        // The host time a buffer gets is when it is presented to the device; the device's own
        // latency (and the safety offset it keeps) come after.
        self.latency = f64::from(latency + safety) / rate;
    }

    pub fn start(&mut self) {
        if !self.running && unsafe { AudioOutputUnitStart(self.unit) } == 0 {
            self.running = true;
        }
    }

    pub fn stop(&mut self) {
        if self.running {
            unsafe { AudioOutputUnitStop(self.unit) };
            self.running = false;
        }
    }

    pub fn set_gain(&self, g: f32) {
        unsafe { &*self.cb }.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    /// The stream frame being heard now (None before the first buffer).
    pub fn heard_frame(&self) -> Option<u64> {
        let cb = unsafe { &*self.cb };
        let frame = cb.last_frame.load(Ordering::Acquire);
        let time = f64::from_bits(cb.last_time.load(Ordering::Relaxed));
        if time == 0.0 {
            return None;
        }
        let since = now_seconds() - time - self.latency;
        let heard = frame as f64 + since * f64::from(self.rate);
        // Never past what was rendered.
        let rendered = cb.frames.load(Ordering::Relaxed) as f64;
        Some(heard.clamp(0.0, rendered).floor() as u64)
    }

    /// Render to speaker, ms: the hardware buffer plus the device latency.
    pub fn latency_ms(&self) -> f64 {
        (self.latency + f64::from(self.buffer_frames) / f64::from(self.rate)) * 1000.0
    }
}

const SCOPE_GLOBAL_OBJ: u32 = fourcc(b"glob");

fn check(status: OSStatus, what: &str) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{what} failed (OSStatus {status})")) }
}

impl Drop for Output {
    fn drop(&mut self) {
        unsafe {
            AudioOutputUnitStop(self.unit);
            AudioUnitUninitialize(self.unit);
            AudioComponentInstanceDispose(self.unit);
            // The unit is gone, so nothing calls back any more.
            drop(Box::from_raw(self.cb as *mut Callback));
        }
    }
}
