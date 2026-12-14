//! Talking with the person at the computer (`voice`): the viewer's voice plays on this
//! computer's speakers, and its microphone goes back to the viewer mixed into the computer's
//! sound. Echo cancellation keeps the viewer from hearing themselves. Owner only; the person
//! at the computer is told when a call starts and ends. macOS for now (Apple's voice
//! processing audio unit does the echo cancellation).
//!
//! The viewer's voice arrives as KIND_MIC datagrams, as for the viewer's microphone, but
//! goes to the speakers instead of a virtual microphone while a call is on.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Half a second either way: more is a delay worth dropping.
const MAX_QUEUED: usize = glass_proto::AUDIO_SAMPLE_RATE as usize / 2;

/// The viewer's voice, waiting for the speakers (mono, -1..1).
static SPEAK: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());
/// This computer's microphone, waiting to go out with its sound (mono, -1..1).
static HEARD: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());
/// Sessions in a call.
static CALLS: AtomicUsize = AtomicUsize::new(0);
static ON: AtomicBool = AtomicBool::new(false);

pub fn supported() -> bool {
    crate::testmode::enabled() || cfg!(target_os = "macos")
}

/// A call is on: the viewer's voice goes to the speakers.
pub fn active() -> bool {
    ON.load(Ordering::Relaxed)
}

fn push(q: &Mutex<VecDeque<f32>>, samples: impl Iterator<Item = f32>) {
    let mut q = q.lock().unwrap_or_else(|e| e.into_inner());
    q.extend(samples);
    let extra = q.len().saturating_sub(MAX_QUEUED);
    q.drain(..extra);
}

/// The viewer's voice (mono s16 LE at 48 kHz), for the speakers.
pub fn play(pcm: &[u8]) {
    push(&SPEAK, pcm.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0));
}

/// Adds this computer's microphone to `samples` (interleaved, `channels` per frame) on
/// their way to viewers.
pub fn mix(samples: &mut [i16], channels: usize) {
    let mut heard = HEARD.lock().unwrap_or_else(|e| e.into_inner());
    for frame in samples.chunks_exact_mut(channels.max(1)) {
        let Some(v) = heard.pop_front() else { break };
        let add = (v * 32767.0) as i32;
        for s in frame {
            *s = (*s as i32 + add).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        }
    }
}

/// Called as the microphone delivers (macOS: lets silence stand in for system sound that
/// isn't coming, so the microphone still goes out).
static ON_HEARD: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>> = std::sync::OnceLock::new();

pub fn on_heard(f: impl Fn() + Send + Sync + 'static) {
    let _ = ON_HEARD.set(Box::new(f));
}

/// One session's part in a call; it leaves the call when dropped.
pub struct Session {
    on: bool,
    /// The session's KIND_MIC datagrams are wanted (the viewer's voice).
    flag: std::sync::Arc<AtomicBool>,
    who: String,
}

impl Session {
    pub fn new(flag: std::sync::Arc<AtomicBool>, who: String) -> Self {
        Self { on: false, flag, who }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn set(&mut self, on: bool) -> anyhow::Result<()> {
        if on == self.on {
            return Ok(());
        }
        if on {
            anyhow::ensure!(supported(), "Talking with the person at the computer needs a Mac there, for now.");
            if CALLS.fetch_add(1, Ordering::SeqCst) == 0
                && let Err(e) = start()
            {
                CALLS.fetch_sub(1, Ordering::SeqCst);
                return Err(e);
            }
            crate::notify::notify("Glass", &format!("{} is talking with you. Your microphone is on until they hang up.", self.who));
        } else {
            if CALLS.fetch_sub(1, Ordering::SeqCst) == 1 {
                stop();
            }
            crate::notify::notify("Glass", &format!("{} hung up. Your microphone is off.", self.who));
        }
        self.on = on;
        self.flag.store(on, Ordering::Relaxed);
        tracing::info!("voice: {} {}", self.who, if on { "on" } else { "off" });
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.on {
            let _ = self.set(false);
        }
    }
}

fn start() -> anyhow::Result<()> {
    SPEAK.lock().unwrap_or_else(|e| e.into_inner()).clear();
    HEARD.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if crate::testmode::enabled() {
        crate::testmode::record("voice", serde_json::json!(true));
    } else {
        #[cfg(target_os = "macos")]
        mac::start()?;
    }
    ON.store(true, Ordering::Relaxed);
    Ok(())
}

fn stop() {
    ON.store(false, Ordering::Relaxed);
    if crate::testmode::enabled() {
        crate::testmode::record("voice", serde_json::json!(false));
        return;
    }
    #[cfg(target_os = "macos")]
    mac::stop();
}

#[cfg(target_os = "macos")]
mod mac {
    //! Apple's voice processing I/O unit: plays to the default output and records the
    //! default input with what it played (and other noise) taken out.

    use std::ffi::c_void;
    use std::sync::Mutex;

    use anyhow::{Result, ensure};

    #[repr(C)]
    struct ComponentDescription {
        kind: u32,
        sub_kind: u32,
        manufacturer: u32,
        flags: u32,
        flags_mask: u32,
    }

    #[repr(C)]
    struct StreamFormat {
        sample_rate: f64,
        format: u32,
        flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels: u32,
        bits: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct Buffer {
        channels: u32,
        size: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    struct BufferList {
        count: u32,
        buffers: [Buffer; 1],
    }

    type RenderProc = extern "C" fn(*mut c_void, *mut u32, *const c_void, u32, u32, *mut BufferList) -> i32;

    #[repr(C)]
    struct Callback {
        proc_: RenderProc,
        refcon: *mut c_void,
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    unsafe extern "C" {
        fn AudioComponentFindNext(after: *mut c_void, desc: *const ComponentDescription) -> *mut c_void;
        fn AudioComponentInstanceNew(component: *mut c_void, out: *mut *mut c_void) -> i32;
        fn AudioComponentInstanceDispose(unit: *mut c_void) -> i32;
        fn AudioUnitSetProperty(unit: *mut c_void, id: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> i32;
        fn AudioUnitInitialize(unit: *mut c_void) -> i32;
        fn AudioUnitUninitialize(unit: *mut c_void) -> i32;
        fn AudioOutputUnitStart(unit: *mut c_void) -> i32;
        fn AudioOutputUnitStop(unit: *mut c_void) -> i32;
        fn AudioUnitRender(unit: *mut c_void, flags: *mut u32, ts: *const c_void, bus: u32, frames: u32, data: *mut BufferList) -> i32;
    }

    const fn fourcc(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }
    const ENABLE_IO: u32 = 2003;
    const SET_INPUT_CALLBACK: u32 = 2005;
    const SET_RENDER_CALLBACK: u32 = 23;
    const STREAM_FORMAT: u32 = 8;
    const GLOBAL: u32 = 0;
    const INPUT: u32 = 1;
    const OUTPUT: u32 = 2;
    /// Bus 0 is the speaker side, bus 1 the microphone side.
    const SPEAKER: u32 = 0;
    const MIC: u32 = 1;

    /// The running unit (a pointer, kept as a number so it can sit in a static).
    static UNIT: Mutex<Option<usize>> = Mutex::new(None);

    fn check(status: i32, what: &str) -> Result<()> {
        ensure!(status == 0, "{what} failed ({status})");
        Ok(())
    }

    unsafe fn set<T>(unit: *mut c_void, id: u32, scope: u32, element: u32, value: &T, what: &str) -> Result<()> {
        check(unsafe { AudioUnitSetProperty(unit, id, scope, element, (value as *const T).cast(), size_of::<T>() as u32) }, what)
    }

    pub fn start() -> Result<()> {
        let mut running = UNIT.lock().unwrap();
        if running.is_some() {
            return Ok(());
        }
        let desc = ComponentDescription { kind: fourcc(b"auou"), sub_kind: fourcc(b"vpio"), manufacturer: fourcc(b"appl"), flags: 0, flags_mask: 0 };
        unsafe {
            let component = AudioComponentFindNext(std::ptr::null_mut(), &desc);
            ensure!(!component.is_null(), "this Mac has no voice processing audio unit");
            let mut unit = std::ptr::null_mut();
            check(AudioComponentInstanceNew(component, &mut unit), "opening the voice unit")?;
            let made = (|| -> Result<()> {
                set(unit, ENABLE_IO, INPUT, MIC, &1u32, "turning on the microphone")?;
                set(unit, ENABLE_IO, OUTPUT, SPEAKER, &1u32, "turning on the speakers")?;
                let format = StreamFormat {
                    sample_rate: glass_proto::AUDIO_SAMPLE_RATE as f64,
                    format: fourcc(b"lpcm"),
                    flags: 1 | 8, // float, packed
                    bytes_per_packet: 4,
                    frames_per_packet: 1,
                    bytes_per_frame: 4,
                    channels: 1,
                    bits: 32,
                    reserved: 0,
                };
                set(unit, STREAM_FORMAT, OUTPUT, MIC, &format, "the microphone's format")?;
                set(unit, STREAM_FORMAT, INPUT, SPEAKER, &format, "the speakers' format")?;
                set(unit, SET_RENDER_CALLBACK, INPUT, SPEAKER, &Callback { proc_: speak, refcon: std::ptr::null_mut() }, "the speaker callback")?;
                set(unit, SET_INPUT_CALLBACK, GLOBAL, MIC, &Callback { proc_: heard, refcon: unit }, "the microphone callback")?;
                check(AudioUnitInitialize(unit), "starting the voice unit")?;
                check(AudioOutputUnitStart(unit), "starting the voice unit")
            })();
            if let Err(e) = made {
                AudioComponentInstanceDispose(unit);
                return Err(e);
            }
            *running = Some(unit as usize);
        }
        tracing::info!("voice: microphone and speakers on, with echo cancellation");
        Ok(())
    }

    pub fn stop() {
        if let Some(unit) = UNIT.lock().unwrap().take() {
            let unit = unit as *mut c_void;
            unsafe {
                AudioOutputUnitStop(unit);
                AudioUnitUninitialize(unit);
                AudioComponentInstanceDispose(unit);
            }
        }
    }

    /// The speakers want `frames` samples of the viewer's voice.
    extern "C" fn speak(_: *mut c_void, _: *mut u32, _: *const c_void, _: u32, frames: u32, data: *mut BufferList) -> i32 {
        let Some(list) = (unsafe { data.as_mut() }) else { return 0 };
        let buf = &mut list.buffers[0];
        let out = unsafe { std::slice::from_raw_parts_mut(buf.data.cast::<f32>(), (buf.size / 4).min(frames) as usize) };
        let mut q = super::SPEAK.lock().unwrap_or_else(|e| e.into_inner());
        for s in out {
            *s = q.pop_front().unwrap_or(0.0);
        }
        0
    }

    /// The microphone has `frames` samples (echo taken out) to fetch.
    extern "C" fn heard(unit: *mut c_void, flags: *mut u32, ts: *const c_void, _: u32, frames: u32, _: *mut BufferList) -> i32 {
        thread_local! {
            static BUF: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        BUF.with_borrow_mut(|buf| {
            buf.resize(frames as usize, 0.0);
            let mut list = BufferList { count: 1, buffers: [Buffer { channels: 1, size: frames * 4, data: buf.as_mut_ptr().cast() }] };
            let status = unsafe { AudioUnitRender(unit, flags, ts, super::mac::MIC, frames, &mut list) };
            if status == 0 {
                super::push(&super::HEARD, buf.iter().copied());
                if let Some(f) = super::ON_HEARD.get() {
                    f();
                }
            }
            status
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    #[ignore = "uses this Mac's microphone and speakers"]
    fn the_voice_unit_records_and_plays() {
        super::mac::start().unwrap();
        super::play(&vec![0u8; 48_000 * 2]);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let heard = super::HEARD.lock().unwrap().len();
        super::mac::stop();
        assert!(heard > 10_000, "only {heard} samples from the microphone");
    }
}
