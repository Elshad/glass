//! The computer's camera (`camera`): its owner sees the room, in a small window beside the
//! screen. Owner only; the person at the computer is told when someone starts and stops
//! watching (and the Mac's camera light is on meanwhile). macOS for now.
//!
//! One capture serves every session watching: small JPEG pictures (at most 640 wide, a
//! few a second) go out on the control stream as `ServerMsg::Camera`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::{broadcast, mpsc};

use crate::control::ServerMsg;

/// Pictures a second.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const FPS: u32 = 6;
/// The widest picture sent.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_WIDTH: usize = 640;

/// The latest pictures (base64 JPEG), for every session watching.
static FRAMES: LazyLock<broadcast::Sender<String>> = LazyLock::new(|| broadcast::channel(2).0);
/// The capture, while anyone watches, and how many do.
static RUNNING: Mutex<Option<(usize, Capture)>> = Mutex::new(None);

pub fn supported() -> bool {
    crate::testmode::enabled() || cfg!(target_os = "macos")
}

enum Capture {
    /// Testmode: a small constant picture, until dropped.
    Test(Arc<AtomicBool>),
    #[cfg(target_os = "macos")]
    #[allow(dead_code)]
    Mac(mac::Capture),
}

#[allow(irrefutable_let_patterns)]
impl Drop for Capture {
    fn drop(&mut self) {
        if let Capture::Test(stop) = self {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

fn start() -> anyhow::Result<Capture> {
    if crate::testmode::enabled() {
        crate::testmode::record("camera", serde_json::json!(true));
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        std::thread::spawn(move || {
            use base64::Engine;
            let jpeg = base64::engine::general_purpose::STANDARD.encode(include_bytes!("../assets/test-camera.jpg"));
            while !done.load(Ordering::Relaxed) {
                let _ = FRAMES.send(jpeg.clone());
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        });
        return Ok(Capture::Test(stop));
    }
    #[cfg(target_os = "macos")]
    return Ok(Capture::Mac(mac::start()?));
    #[cfg(not(target_os = "macos"))]
    anyhow::bail!("Seeing the computer's camera needs a Mac there, for now.")
}

/// One session's view of the camera.
pub struct Session {
    task: Option<tokio::task::JoinHandle<()>>,
    who: String,
}

impl Session {
    pub fn new(who: String) -> Self {
        Self { task: None, who }
    }

    pub fn set(&mut self, on: bool, tx: mpsc::UnboundedSender<ServerMsg>) -> anyhow::Result<()> {
        if on == self.task.is_some() {
            return Ok(());
        }
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            anyhow::ensure!(supported(), "Seeing the computer's camera needs a Mac there, for now.");
            match running.as_mut() {
                Some((watchers, _)) => *watchers += 1,
                None => *running = Some((1, start()?)),
            }
            let mut frames = FRAMES.subscribe();
            self.task = Some(tokio::spawn(async move {
                loop {
                    match frames.recv().await {
                        Ok(jpeg) => {
                            if tx.send(ServerMsg::Camera { jpeg }).is_err() {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                }
            }));
            crate::notify::notify("Glass", &format!("{} is seeing your camera.", self.who));
        } else {
            if let Some(task) = self.task.take() {
                task.abort();
            }
            if let Some((watchers, _)) = running.as_mut() {
                *watchers -= 1;
                if *watchers == 0 {
                    *running = None;
                    if crate::testmode::enabled() {
                        crate::testmode::record("camera", serde_json::json!(false));
                    }
                }
            }
            crate::notify::notify("Glass", &format!("{} stopped seeing your camera.", self.who));
        }
        tracing::info!("camera: {} {}", self.who, if on { "on" } else { "off" });
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.task.is_some() {
            let (tx, _) = mpsc::unbounded_channel();
            let _ = self.set(false, tx);
        }
    }
}

/// A BGRA picture made at most MAX_WIDTH wide, as base64 JPEG.
#[cfg(target_os = "macos")]
fn encode(w: usize, h: usize, bgra: &[u8]) -> Option<String> {
    use base64::Engine;
    let step = w.div_ceil(MAX_WIDTH).max(1);
    let (ow, oh) = (w / step, h / step);
    let mut rgb = Vec::with_capacity(ow * oh * 3);
    for y in 0..oh {
        for x in 0..ow {
            // The average of each step × step block.
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for dy in 0..step {
                let row = (y * step + dy) * w * 4;
                for dx in 0..step {
                    let p = row + (x * step + dx) * 4;
                    b += bgra[p] as u32;
                    g += bgra[p + 1] as u32;
                    r += bgra[p + 2] as u32;
                }
            }
            let n = (step * step) as u32;
            rgb.extend_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 65)
        .encode(&rgb, ow as u32, oh as u32, image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(jpeg))
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use anyhow::{Context, bail};
    use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
    use objc2_av_foundation::{
        AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput, AVCaptureOutput,
        AVCaptureSession, AVCaptureSessionPreset640x480, AVCaptureVideoDataOutput,
        AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
    };
    use objc2_core_media::CMSampleBuffer;
    use objc2_foundation::{NSDictionary, NSNumber, NSString};

    pub struct Ivars {
        last: Mutex<Option<Instant>>,
    }

    define_class!(
        /// Turns the camera's frames into pictures for crate::camera::FRAMES.
        #[unsafe(super(NSObject))]
        #[name = "GlassCameraOutput"]
        #[ivars = Ivars]
        struct Output;

        unsafe impl NSObjectProtocol for Output {}

        unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Output {
            #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
            unsafe fn did_output(&self, _output: &AVCaptureOutput, sample: &CMSampleBuffer, _connection: &AVCaptureConnection) {
                {
                    let mut last = self.ivars().last.lock().unwrap_or_else(|e| e.into_inner());
                    let now = Instant::now();
                    if last.is_some_and(|t| now - t < Duration::from_secs(1) / super::FPS) {
                        return;
                    }
                    *last = Some(now);
                }
                if super::FRAMES.receiver_count() == 0 {
                    return;
                }
                let Some(image) = (unsafe { sample.image_buffer() }) else { return };
                let Some((w, h, bgra)) = crate::platform::capture::copy_bgra(&image) else { return };
                if let Some(jpeg) = super::encode(w, h, &bgra) {
                    let _ = super::FRAMES.send(jpeg);
                }
            }
        }
    );

    pub struct Capture {
        session: Retained<AVCaptureSession>,
        _output: Retained<AVCaptureVideoDataOutput>,
        _delegate: Retained<Output>,
        _queue: DispatchRetained<DispatchQueue>,
    }

    // SAFETY: AVCaptureSession is thread safe; the rest is only kept alive here.
    unsafe impl Send for Capture {}

    impl Drop for Capture {
        fn drop(&mut self) {
            unsafe { self.session.stopRunning() };
            tracing::info!("camera: off");
        }
    }

    pub fn start() -> anyhow::Result<Capture> {
        let video = unsafe { AVMediaTypeVideo }.context("no video media type")?;
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
        if status == AVAuthorizationStatus::Denied || status == AVAuthorizationStatus::Restricted {
            bail!("Glass can't use this Mac's camera: turn it on in System Settings → Privacy & Security → Camera.");
        }
        let device =
            unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) }.context("This Mac has no camera.")?;
        let input = unsafe { AVCaptureDeviceInput::deviceInputWithDevice_error(&device) }
            .map_err(|e| anyhow::anyhow!("the camera: {}", e.localizedDescription()))?;
        let session = unsafe { AVCaptureSession::new() };
        let output = unsafe { AVCaptureVideoDataOutput::new() };
        let delegate = Output::alloc().set_ivars(Ivars { last: Mutex::new(None) });
        let delegate: Retained<Output> = unsafe { msg_send![super(delegate), init] };
        let queue = DispatchQueue::new("glass.camera", DispatchQueueAttr::SERIAL);
        unsafe {
            session.beginConfiguration();
            if session.canSetSessionPreset(AVCaptureSessionPreset640x480) {
                session.setSessionPreset(AVCaptureSessionPreset640x480);
            }
            if !session.canAddInput(&input) {
                bail!("the camera is busy");
            }
            session.addInput(&input);
            let key = NSString::from_str("PixelFormatType"); // kCVPixelBufferPixelFormatTypeKey
            let format = NSNumber::new_u32(u32::from_be_bytes(*b"BGRA"));
            let settings = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[&*format as &AnyObject]);
            output.setVideoSettings(Some(&settings));
            output.setAlwaysDiscardsLateVideoFrames(true);
            output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
            if !session.canAddOutput(&output) {
                bail!("can't take pictures from the camera");
            }
            session.addOutput(&output);
            session.commitConfiguration();
            if status == AVAuthorizationStatus::NotDetermined {
                // macOS asks the person at the computer; the pictures start once they allow it.
                let asked = session.clone();
                let answer = block2::RcBlock::new(move |ok: objc2::runtime::Bool| {
                    tracing::info!("camera: {}", if ok.as_bool() { "allowed" } else { "not allowed" });
                    if ok.as_bool() {
                        asked.startRunning();
                    }
                });
                AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answer);
            } else {
                session.startRunning();
            }
        }
        tracing::info!("camera: on ({})", unsafe { device.localizedName() });
        Ok(Capture { session, _output: output, _delegate: delegate, _queue: queue })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn pictures_are_small_jpegs() {
        let (w, h) = (1280, 720);
        let bgra: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, 90, 200, 255]).collect();
        let jpeg = super::encode(w, h, &bgra).unwrap();
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(jpeg).unwrap();
        let picture = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((picture.width(), picture.height()), (640, 360));
    }

    /// Needs a camera (and the terminal allowed to use it): `cargo test -- --ignored camera`.
    #[test]
    #[ignore]
    fn the_camera_takes_pictures() {
        let mut frames = super::FRAMES.subscribe();
        let _capture = super::mac::start().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match frames.try_recv() {
                Ok(jpeg) => {
                    assert!(jpeg.starts_with("/9j/"), "a JPEG");
                    eprintln!("picture: {} bytes of base64", jpeg.len());
                    return;
                }
                Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
                Err(e) => panic!("no picture: {e}"),
            }
        }
    }
}
