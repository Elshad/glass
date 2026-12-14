//! While anyone is viewing, an optional plain background in place of the wallpaper (the
//! picture around windows is cheaper to send and sharpens sooner); once the last viewer
//! leaves, optionally locking this computer. `glass config plain-wallpaper on`,
//! `glass config lock-on-leave on`.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use tracing::{info, warn};

/// A viewer back this soon (a dropped connection, a reload) finds things as they left them.
fn grace() -> Duration {
    if crate::testmode::enabled() { Duration::from_millis(300) } else { Duration::from_secs(5) }
}

/// The wallpaper to put back, kept on disk so a host that stopped while someone was
/// viewing puts it back when it starts again.
fn saved_path() -> PathBuf {
    crate::config_dir().join("wallpaper-to-restore.json")
}

pub fn watch() {
    if let Err(e) = restore_wallpaper() {
        warn!("putting the wallpaper back: {e:#}");
    }
    tokio::spawn(async move {
        let mut rx = crate::viewers::subscribe();
        let mut viewed = false;
        loop {
            let n = rx.borrow_and_update().len();
            if n > 0 && !viewed {
                viewed = true;
                if crate::settings::load().plain_wallpaper {
                    blocking(plain_wallpaper, "a plain wallpaper").await;
                }
            } else if n == 0 && viewed {
                let back = matches!(tokio::time::timeout(grace(), rx.wait_for(|v| !v.is_empty())).await, Ok(Ok(_)));
                if back {
                    continue;
                }
                viewed = false;
                blocking(restore_wallpaper, "putting the wallpaper back").await;
                if crate::settings::load().lock_on_leave {
                    info!("the last viewer left: locking this computer");
                    blocking(lock, "locking").await;
                }
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    });
}

async fn blocking(f: fn() -> Result<()>, what: &str) {
    match tokio::task::spawn_blocking(f).await {
        Ok(Err(e)) => warn!("{what}: {e:#}"),
        Err(e) => warn!("{what}: {e}"),
        Ok(Ok(())) => {}
    }
}

fn lock() -> Result<()> {
    if crate::testmode::enabled() {
        crate::testmode::record("lock", serde_json::json!(true));
        return Ok(());
    }
    os::lock()
}

fn plain_wallpaper() -> Result<()> {
    let path = saved_path();
    if !path.exists() {
        let current = if crate::testmode::enabled() { Vec::new() } else { os::current()? };
        std::fs::write(&path, serde_json::to_vec(&current)?)?;
    }
    if crate::testmode::enabled() {
        crate::testmode::record("wallpaper", serde_json::json!("plain"));
        return Ok(());
    }
    os::plain()
}

fn restore_wallpaper() -> Result<()> {
    let path = saved_path();
    let Ok(raw) = std::fs::read(&path) else { return Ok(()) };
    let saved: Vec<String> = serde_json::from_slice(&raw).unwrap_or_default();
    if crate::testmode::enabled() {
        crate::testmode::record("wallpaper", serde_json::json!("restored"));
    } else {
        os::restore(&saved)?;
    }
    std::fs::remove_file(&path)?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod os {
    use anyhow::{Context, Result, ensure};
    use objc2::rc::Retained;
    use objc2::{ClassType, msg_send};
    use objc2_app_kit::{NSScreen, NSWorkspace};
    use objc2_foundation::{NSArray, NSDictionary, NSString, NSURL};

    pub fn lock() -> Result<()> {
        // What the menu bar's Lock Screen does; there's no public call for it.
        unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login".as_ptr(), libc::RTLD_LAZY);
            ensure!(!lib.is_null(), "the login framework isn't there");
            let f = libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr());
            ensure!(!f.is_null(), "this macOS can't lock the screen that way");
            let f: extern "C" fn() -> i32 = std::mem::transmute(f);
            ensure!(f() == 0, "macOS didn't lock the screen");
        }
        Ok(())
    }

    fn screens() -> Retained<NSArray<NSScreen>> {
        // objc2 keeps NSScreen to the main thread; the host has none, and reading the list
        // from elsewhere is fine.
        unsafe { msg_send![NSScreen::class(), screens] }
    }

    fn set(screen: &NSScreen, path: &str) -> Result<()> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        unsafe { NSWorkspace::sharedWorkspace().setDesktopImageURL_forScreen_options_error(&url, screen, &NSDictionary::new()) }
            .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))
    }

    pub fn current() -> Result<Vec<String>> {
        let ws = NSWorkspace::sharedWorkspace();
        Ok(screens()
            .iter()
            .map(|s| ws.desktopImageURLForScreen(&s).and_then(|u| u.path()).map(|p| p.to_string()).unwrap_or_default())
            .collect())
    }

    pub fn plain() -> Result<()> {
        let path = crate::config_dir().join("plain-wallpaper.png");
        if !path.exists() {
            let mut png = Vec::new();
            let mut enc = png::Encoder::new(&mut png, 8, 8);
            enc.set_color(png::ColorType::Rgb);
            enc.write_header()?.write_image_data(&[0x20, 0x21, 0x24].repeat(64))?;
            std::fs::write(&path, png)?;
        }
        let path = path.to_str().context("config folder path")?;
        for s in screens().iter() {
            set(&s, path)?;
        }
        Ok(())
    }

    pub fn restore(saved: &[String]) -> Result<()> {
        for (s, path) in screens().iter().zip(saved) {
            if !path.is_empty() {
                set(&s, path)?;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use anyhow::Result;
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    pub fn lock() -> Result<()> {
        unsafe { windows::Win32::System::Shutdown::LockWorkStation() }?;
        Ok(())
    }

    pub fn current() -> Result<Vec<String>> {
        let mut buf = [0u16; 1024];
        unsafe {
            SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, Some(buf.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
        }?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(vec![String::from_utf16_lossy(&buf[..n])])
    }

    /// Not saved to the user's profile, so signing out puts the wallpaper back too.
    fn set(path: &str) -> Result<()> {
        let mut w: Vec<u16> = path.encode_utf16().chain([0]).collect();
        unsafe { SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(w.as_mut_ptr().cast()), SPIF_SENDCHANGE) }?;
        Ok(())
    }

    pub fn plain() -> Result<()> {
        set("")
    }

    pub fn restore(saved: &[String]) -> Result<()> {
        saved.first().map_or(Ok(()), |p| set(p))
    }
}

#[cfg(target_os = "linux")]
mod os {
    use anyhow::{Result, ensure};
    use std::process::Command;

    const SCHEMA: &str = "org.gnome.desktop.background";

    pub fn lock() -> Result<()> {
        let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
        ensure!(
            ok(Command::new("loginctl").arg("lock-session")) || ok(Command::new("xdg-screensaver").arg("lock")),
            "neither loginctl nor xdg-screensaver could lock this session"
        );
        Ok(())
    }

    /// GNOME's; other desktops keep their wallpaper.
    pub fn current() -> Result<Vec<String>> {
        let out = Command::new("gsettings").args(["get", SCHEMA, "picture-options"]).output()?;
        ensure!(out.status.success(), "no GNOME background settings");
        Ok(vec![String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string()])
    }

    fn set(options: &str) -> Result<()> {
        ensure!(Command::new("gsettings").args(["set", SCHEMA, "picture-options", options]).status()?.success(), "gsettings failed");
        Ok(())
    }

    pub fn plain() -> Result<()> {
        set("none")
    }

    pub fn restore(saved: &[String]) -> Result<()> {
        saved.first().filter(|o| !o.is_empty()).map_or(Ok(()), |o| set(o))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn this_macos_can_lock_the_screen() {
        unsafe {
            let lib = libc::dlopen(c"/System/Library/PrivateFrameworks/login.framework/Versions/Current/login".as_ptr(), libc::RTLD_LAZY);
            assert!(!lib.is_null());
            assert!(!libc::dlsym(lib, c"SACLockScreenImmediate".as_ptr()).is_null());
        }
    }

    #[test]
    #[ignore = "reads this Mac's wallpaper"]
    fn reads_the_wallpaper() {
        let current = super::os::current().unwrap();
        println!("{current:?}");
        assert!(current.iter().any(|p| !p.is_empty()));
    }
}
