//! App links (`glass link --app Figma`): a device that opens one sees and uses that app
//! and nothing else of this computer, as if it were made for the device. The app gets a
//! display of its own in the device's shape (a virtual one, out of the way of the person
//! here); its windows fill it, and only its windows (menus, sheets and popovers too) are
//! captured. macOS only for now.
//!
//! The session's display and windows live here; `server` decides when (`app_start`,
//! `app_end`) and streams it (`Layout::App`).

use serde::Serialize;

/// What a viewer shows for an app link: its name and icon (Home Screen, title).
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    pub bundle: String,
    pub name: String,
    /// A 180×180 PNG, as a `data:` URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

pub fn info(bundle: &str) -> AppInfo {
    AppInfo { bundle: bundle.into(), name: display_name(bundle), icon: icon_data_url(bundle) }
}

#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(not(target_os = "macos"))]
pub fn display_name(bundle: &str) -> String {
    bundle.to_string()
}

#[cfg(not(target_os = "macos"))]
fn icon_data_url(_: &str) -> Option<String> {
    None
}

/// A small icon for menus (64×64 PNG `data:` URL).
#[cfg(not(target_os = "macos"))]
pub fn menu_icon(_: &str) -> Option<String> {
    None
}

/// The bundle id for an app named by its bundle id or its name.
#[cfg(not(target_os = "macos"))]
pub fn resolve(_: &str) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};
    use base64::Engine;
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
    use objc2_core_graphics::{CGDirectDisplayID, CGDisplayBounds};
    use objc2_foundation::NSString;

    use crate::platform::virtual_display::VirtualDisplay;

    /// The bundle id for an app named by its bundle id or its name (as in /Applications).
    pub fn resolve(query: &str) -> Option<String> {
        crate::launch::find_bundle(query)
    }

    fn app_path(bundle: &str) -> Option<String> {
        NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))
            .and_then(|u| u.path())
            .map(|p| p.to_string())
    }

    /// "Figma", from its bundle id (the bundle id itself when it isn't installed).
    pub fn display_name(bundle: &str) -> String {
        app_path(bundle)
            .and_then(|p| {
                std::path::Path::new(&p).file_stem().map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| bundle.to_string())
    }

    /// The app's icon, 180×180 PNG (the size iOS uses for the Home Screen), as a `data:` URL.
    pub(super) fn icon_data_url(bundle: &str) -> Option<String> {
        icon_url(bundle, 180)
    }

    /// A small icon for menus (64×64, for 32 points on a Retina screen).
    pub fn menu_icon(bundle: &str) -> Option<String> {
        icon_url(bundle, 64)
    }

    fn icon_url(bundle: &str, size: u32) -> Option<String> {
        static CACHE: Mutex<Option<HashMap<(String, u32), Option<String>>>> = Mutex::new(None);
        let key = (bundle.to_string(), size);
        if let Some(hit) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
            return hit.clone();
        }
        let url = icon_png(bundle, size).map(|png| {
            format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
        });
        CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, url.clone());
        url
    }

    fn icon_png(bundle: &str, size: u32) -> Option<Vec<u8>> {
        let path = app_path(bundle)?;
        // Drawn at the size wanted: app icons render lazily, and asking for the TIFF straight
        // away can get the blank placeholder instead.
        let image = NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path));
        image.setSize(objc2_foundation::NSSize::new(size as f64, size as f64));
        let mut rect = objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0.0, 0.0),
            objc2_foundation::NSSize::new(size as f64, size as f64),
        );
        // SAFETY: `rect` outlives the call; no context or hints.
        let cg = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
        let rep = objc2_app_kit::NSBitmapImageRep::initWithCGImage(<objc2_app_kit::NSBitmapImageRep as objc2::AnyThread>::alloc(), &cg);
        // SAFETY: an empty properties dictionary.
        let tiff = unsafe {
            rep.representationUsingType_properties(
                objc2_app_kit::NSBitmapImageFileType::PNG,
                &objc2_foundation::NSDictionary::new(),
            )
        }?;
        // Per call: menus fetch icons on their own threads.
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("glass-icon-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        let (input, output) = (dir.join("in.png"), dir.join("icon.png"));
        std::fs::write(&input, tiff.to_vec()).ok()?;
        // sips picks the icon's largest picture and scales it.
        let ok = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "png", "-z", &size.to_string(), &size.to_string()])
            .arg(&input)
            .arg("--out")
            .arg(&output)
            .output()
            .is_ok_and(|o| o.status.success());
        let png = ok.then(|| std::fs::read(&output).ok()).flatten();
        let _ = std::fs::remove_dir_all(&dir);
        png
    }

    /// The app's process, opening it (in the background) if it isn't running.
    pub fn launch(bundle: &str) -> Result<i32> {
        if let Some(pid) = running(bundle) {
            return Ok(pid);
        }
        open(bundle)?;
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(pid) = running(bundle) {
                return Ok(pid);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("{} didn't start", display_name(bundle))
    }

    /// `open -g -b`: opens the app, or (running with no windows) asks it for one, as a click
    /// on its Dock icon would, without bringing it in front of the person here.
    pub fn open(bundle: &str) -> Result<()> {
        let out = std::process::Command::new("/usr/bin/open").args(["-g", "-b", bundle]).output()?;
        if !out.status.success() {
            bail!("couldn't open {}: {}", display_name(bundle), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    pub fn running(bundle: &str) -> Option<i32> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle))
            .iter()
            .find(|a| !a.isTerminated())
            .map(|a| a.processIdentifier())
    }

    pub fn is_running(pid: i32) -> bool {
        NSRunningApplication::runningApplicationWithProcessIdentifier(pid).is_some_and(|a| !a.isTerminated())
    }

    /// The app in front (it gets the keyboard), if it isn't already.
    pub fn activate(pid: i32) {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return };
        if !app.isActive() {
            #[allow(deprecated)]
            app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
        }
    }

    /// A display's bounds, global points: [x, y, w, h].
    fn bounds(display: CGDirectDisplayID) -> [f64; 4] {
        let b = CGDisplayBounds(display);
        [b.origin.x, b.origin.y, b.size.width, b.size.height]
    }

    /// The app's session: its display, and how much of the display's top the menu bar keeps.
    pub struct Session {
        pub display: VirtualDisplay,
        pub pid: i32,
        pub bundle: String,
        /// Points at the top of the display the app can't use (its menu bar), left out of
        /// the picture.
        pub top: f64,
    }

    impl Session {
        /// A Retina display `w`×`h` pixels (the device's shape), with the app's windows on it.
        pub fn start(bundle: &str, w: u32, h: u32) -> Result<Session> {
            let pid = launch(bundle)?;
            // Its first window (a running app with none gets asked for one).
            if !wait_for_window(pid, Duration::from_secs(3)) {
                let _ = open(bundle);
                if !wait_for_window(pid, Duration::from_secs(10)) {
                    bail!("{} has no window to show", display_name(bundle));
                }
            }
            let mut display = VirtualDisplay::create_for_app(w & !3, h & !3).context("making the app's display")?;
            display.place_right_of_main()?;
            // macOS lists a new display a moment after it appears.
            std::thread::sleep(Duration::from_millis(300));
            let id = display.id;
            // Filling the whole display shows where the menu bar stops a window; the
            // display then grows by that much, so the app has all of the device's shape.
            crate::platform::ax::fill_app_windows(pid, bounds(id));
            let top = menu_bar(pid, id);
            if top > 0.0 {
                if let Err(e) = display.resize(w & !3, (h & !3) + bar_pixels(top)) {
                    tracing::warn!("app: couldn't make room for the menu bar: {e:#}");
                }
            }
            let mut session = Session { display, pid, bundle: bundle.into(), top };
            session.fill();
            activate(pid);
            Ok(session)
        }

        /// The device turned (or resized): the display takes the new shape.
        pub fn resize(&mut self, w: u32, h: u32) -> Result<()> {
            self.display.resize(w & !3, (h & !3) + bar_pixels(self.top))?;
            std::thread::sleep(Duration::from_millis(300));
            self.fill();
            Ok(())
        }

        /// Where the app's windows go: the display less its menu bar.
        pub fn area(&self) -> [f64; 4] {
            let [x, y, w, h] = bounds(self.display.id);
            [x, y + self.top, w, h - self.top]
        }

        /// Every window of the app onto its display, filling it. How many changed.
        pub fn fill(&mut self) -> usize {
            crate::platform::ax::fill_app_windows(self.pid, self.area()).0
        }
    }

    /// The menu bar's height in Retina pixels, a multiple of 4 (even points).
    fn bar_pixels(top: f64) -> u32 {
        ((top * 2.0).round() as u32 + 3) & !3
    }

    fn wait_for_window(pid: i32, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        loop {
            if !crate::platform::ax::window_tops(pid).is_empty() {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    /// How far down a window asked to sit at the display's top ends up: the menu bar, when
    /// each display has its own. 0 when there's none.
    fn menu_bar(pid: i32, display: CGDirectDisplayID) -> f64 {
        let [_, y, ..] = bounds(display);
        crate::platform::ax::window_tops(pid)
            .into_iter()
            .map(|top| top - y)
            .filter(|d| (0.0..=60.0).contains(d))
            .fold(0.0, f64::max)
    }
}
