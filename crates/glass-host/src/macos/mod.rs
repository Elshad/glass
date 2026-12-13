//! macOS: ScreenCaptureKit capture, VideoToolbox encode, CGEvent input, NSPasteboard,
//! TCC permissions, and a launchd LaunchAgent.

pub mod agent;
pub mod audio;
pub mod ax;
pub mod capture;
pub mod clipboard;
pub mod clock;
pub mod cursor;
pub mod encode;
pub mod front;
pub mod input;
pub mod menubar;
pub mod overlay;
pub mod permissions;
pub mod privacy;
pub mod setup;
pub mod video;
pub mod virtual_display;

pub const OS: &str = "macos";

pub fn os_version() -> String {
    std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .map(|o| format!("macOS {}", String::from_utf8_lossy(&o.stdout).trim()))
        .unwrap_or_default()
}

pub fn log_dir() -> std::path::PathBuf {
    crate::home().join("Library/Logs/Glass")
}

/// Keeps the computer itself awake (so viewers can reach it) while the host runs, but lets
/// the screens sleep as the user set: nothing needs them until someone views
/// ([`screens_awake`]). caffeinate exits when this process does.
pub fn keep_awake() -> Option<std::process::Child> {
    std::process::Command::new("caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .spawn()
        .inspect_err(|e| tracing::warn!("caffeinate: {e}"))
        .ok()
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: *const std::ffi::c_void, level: u32, name: *const std::ffi::c_void, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

/// While someone views or records: wakes the screens and keeps them on (sleeping displays
/// vanish from ScreenCaptureKit). Off again, they sleep as the user set.
pub fn screens_awake(on: bool) {
    use std::sync::Mutex;
    static HELD: Mutex<Option<u32>> = Mutex::new(None);
    let mut held = HELD.lock().unwrap();
    match (on, *held) {
        (true, None) => {
            input::declare_user_active();
            let kind = objc2_core_foundation::CFString::from_str("PreventUserIdleDisplaySleep");
            let name = objc2_core_foundation::CFString::from_str("Glass: someone is viewing this screen");
            let mut id = 0;
            // SAFETY: valid CFStrings; 255 is kIOPMAssertionLevelOn.
            let r = unsafe {
                IOPMAssertionCreateWithName(
                    (&*kind as *const objc2_core_foundation::CFString).cast(),
                    255,
                    (&*name as *const objc2_core_foundation::CFString).cast(),
                    &mut id,
                )
            };
            if r == 0 {
                *held = Some(id);
            } else {
                tracing::warn!("couldn't keep the screens on: IOPMAssertionCreateWithName {r:#x}");
            }
        }
        (false, Some(id)) => {
            // SAFETY: an assertion this process made.
            unsafe { IOPMAssertionRelease(id) };
            *held = None;
        }
        _ => {}
    }
}

/// Asleep displays aren't listed; declaring user activity wakes them.
pub fn wake_displays() {
    let _ = std::process::Command::new("caffeinate")
        .args(["-u", "-t", "1"])
        .status();
}

/// Whether process `pid` is still running.
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}
