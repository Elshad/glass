//! "Fit this device" on X11: the screen takes the viewer's shape through RandR, where the X
//! server lets a screen be any size (a screen in memory: Xorg's dummy driver, Xvfb, Xvnc).
//! A mode of that size is added to the primary output if it has none, and set; the first
//! fit remembers the size it replaced, which comes back when the viewer who fitted leaves.
//! Servers whose outputs take no new modes (xrdp's, a real monitor's) refuse, and say so.

use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto;
use x11rb::rust_connection::RustConnection;

/// The fitted screen: whose it is, and the mode it replaced.
struct Fitted {
    owner: u64,
    original: randr::Mode,
}

static FITTED: Mutex<Option<Fitted>> = Mutex::new(None);

/// Name of the modes added here, by size.
fn mode_name(w: u16, h: u16) -> String {
    format!("{w}x{h}_glass")
}

/// Timings for a `w`×`h` mode at 60 Hz (CVT reduced blanking, near enough: a screen in
/// memory only checks them against the monitor's ranges).
fn mode_info(w: u16, h: u16, name_len: u16) -> randr::ModeInfo {
    let (htotal, vtotal) = (w + 160, h + 35);
    randr::ModeInfo {
        id: 0,
        width: w,
        height: h,
        dot_clock: u32::from(htotal) * u32::from(vtotal) * 60,
        hsync_start: w + 48,
        hsync_end: w + 80,
        htotal,
        hskew: 0,
        vsync_start: h + 3,
        vsync_end: h + 9,
        vtotal,
        name_len,
        mode_flags: randr::ModeFlag::HSYNC_POSITIVE | randr::ModeFlag::VSYNC_NEGATIVE,
    }
}

/// A size the screen can take: width a multiple of 8 (what drivers want), within its limits.
fn fit_size(w: u32, h: u32, min: (u16, u16), max: (u16, u16)) -> (u16, u16) {
    let clamp = |v: u32, lo: u16, hi: u16| v.clamp(u32::from(lo), u32::from(hi)) as u16;
    let w = clamp(w, min.0.max(320), max.0) & !7;
    let h = clamp(h, min.1.max(240), max.1);
    (w, h)
}

/// The screen's primary output (else the first one showing something) and its CRTC.
struct Screen {
    conn: RustConnection,
    root: xproto::Window,
    res: randr::GetScreenResourcesCurrentReply,
    output: randr::Output,
    crtc: randr::Crtc,
    info: randr::GetCrtcInfoReply,
}

fn open() -> Result<Screen> {
    let (conn, screen) = x11rb::connect(None).context("can't reach the X server")?;
    let root = conn.setup().roots[screen].root;
    conn.extension_information(randr::X11_EXTENSION_NAME)?
        .context("the X server has no RandR")?;
    let res = conn.randr_get_screen_resources_current(root)?.reply()?;
    let primary = conn.randr_get_output_primary(root)?.reply()?.output;
    let mut candidates = vec![primary];
    candidates.extend(res.outputs.iter().copied().filter(|&o| o != primary));
    for output in candidates.into_iter().filter(|&o| o != x11rb::NONE) {
        let out = conn
            .randr_get_output_info(output, res.config_timestamp)?
            .reply()?;
        if out.crtc == x11rb::NONE {
            continue;
        }
        let info = conn
            .randr_get_crtc_info(out.crtc, res.config_timestamp)?
            .reply()?;
        return Ok(Screen {
            crtc: out.crtc,
            output,
            info,
            res,
            root,
            conn,
        });
    }
    bail!("no screen output is on")
}

impl Screen {
    fn size(&self) -> (u16, u16) {
        let s = &self.conn.setup().roots[0];
        (s.width_in_pixels, s.height_in_pixels)
    }

    /// The output's mode of this size: one it has, else one made and added now.
    fn mode_for(&self, w: u16, h: u16) -> Result<randr::Mode> {
        let out = self
            .conn
            .randr_get_output_info(self.output, self.res.config_timestamp)?
            .reply()?;
        if let Some(m) = self
            .res
            .modes
            .iter()
            .find(|m| m.width == w && m.height == h && out.modes.contains(&m.id))
        {
            return Ok(m.id);
        }
        let name = mode_name(w, h);
        // Made before (by an earlier fit) but not on this output.
        let made = self.res.modes.iter().scan(0usize, |at, m| {
            let start = *at;
            *at += usize::from(m.name_len);
            Some((m, &self.res.names[start..*at]))
        });
        let mode = match made.into_iter().find(|(_, n)| *n == name.as_bytes()) {
            Some((m, _)) => m.id,
            None => {
                let info = mode_info(w, h, name.len() as u16);
                self.conn
                    .randr_create_mode(self.root, info, name.as_bytes())?
                    .reply()?
                    .mode
            }
        };
        self.conn
            .randr_add_output_mode(self.output, mode)?
            .check()
            .context("this screen takes no new sizes (a real monitor, or xrdp's screen)")?;
        Ok(mode)
    }

    fn mode_size(&self, mode: randr::Mode) -> Option<(u16, u16)> {
        self.res
            .modes
            .iter()
            .find(|m| m.id == mode)
            .map(|m| (m.width, m.height))
    }

    /// Shows `mode` (`w`×`h`) on the CRTC and makes the screen that size. The screen must
    /// hold the CRTC at every step: grow it first, shrink it last.
    fn set(&self, mode: randr::Mode, (w, h): (u16, u16)) -> Result<()> {
        let (cw, ch) = self.size();
        let screen = |w: u16, h: u16| -> Result<()> {
            // Physical size as for 96 dpi, so desktops don't scale their text.
            let mm = |px: u16| (u32::from(px) * 254).div_ceil(960);
            self.conn
                .randr_set_screen_size(self.root, w, h, mm(w), mm(h))?
                .check()?;
            Ok(())
        };
        let (bw, bh) = (cw.max(w), ch.max(h));
        if (bw, bh) != (cw, ch) {
            screen(bw, bh)?;
        }
        let reply = self
            .conn
            .randr_set_crtc_config(
                self.crtc,
                x11rb::CURRENT_TIME,
                self.res.config_timestamp,
                0,
                0,
                mode,
                self.info.rotation,
                &self.info.outputs,
            )?
            .reply()?;
        if reply.status != randr::SetConfig::SUCCESS {
            bail!("the X server refused the size ({:?})", reply.status);
        }
        if (bw, bh) != (w, h) {
            screen(w, h)?;
        }
        self.conn.flush()?;
        Ok(())
    }
}

/// Makes the screen `w`×`h` (about: see [`fit_size`]) for viewer `owner`; returns the size set.
pub fn fit(owner: u64, w: u32, h: u32) -> Result<(u16, u16)> {
    let s = open()?;
    let range = s.conn.randr_get_screen_size_range(s.root)?.reply()?;
    let size = fit_size(
        w,
        h,
        (range.min_width, range.min_height),
        (range.max_width, range.max_height),
    );
    let mode = s.mode_for(size.0, size.1)?;
    s.set(mode, size)?;
    let mut fitted = FITTED.lock().unwrap();
    let original = fitted.as_ref().map_or(s.info.mode, |f| f.original);
    *fitted = Some(Fitted { owner, original });
    Ok(size)
}

/// Puts back the size the screen had before the first fit, if `owner` fitted it (any
/// owner when `None`). Returns that size when it did.
pub fn restore(owner: Option<u64>) -> Result<Option<(u16, u16)>> {
    let mut fitted = FITTED.lock().unwrap();
    let Some(f) = fitted
        .as_ref()
        .filter(|f| owner.is_none_or(|o| o == f.owner))
    else {
        return Ok(None);
    };
    let s = open()?;
    let size = s
        .mode_size(f.original)
        .context("the original size is gone")?;
    s.set(f.original, size)?;
    *fitted = None;
    Ok(Some(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_fit_the_screen_limits() {
        let (min, max) = ((64, 64), (32767, 32767));
        // A tablet's picture area at half size: width down to a multiple of 8.
        assert_eq!(fit_size(1280, 692, min, max), (1280, 692));
        assert_eq!(fit_size(1706, 922, min, max), (1704, 922));
        // Tiny or huge requests stay usable and within what the server takes.
        assert_eq!(fit_size(10, 10, min, max), (320, 240));
        assert_eq!(fit_size(9000, 9000, min, (4096, 4096)), (4096, 4096));
    }

    /// Against a real X server whose screen takes any size (Xorg's dummy driver):
    /// `DISPLAY=:20 cargo test -p glass-host x11_fit -- --ignored`. Changes its screen.
    #[test]
    #[ignore]
    fn fits_and_puts_back_a_screen() {
        let before = open().unwrap().size();
        assert_eq!(fit(1, 1280, 692).unwrap(), (1280, 692));
        assert_eq!(open().unwrap().size(), (1280, 692));
        // Another size for the same viewer (it turned): the first size is still the one kept.
        assert_eq!(fit(1, 1706, 922).unwrap(), (1704, 922));
        assert_eq!(open().unwrap().size(), (1704, 922));
        assert_eq!(
            restore(Some(2)).unwrap(),
            None,
            "only the viewer who fitted puts it back"
        );
        assert_eq!(restore(Some(1)).unwrap(), Some(before));
        assert_eq!(open().unwrap().size(), before);
    }

    #[test]
    fn modes_run_at_about_60_hz() {
        let m = mode_info(1280, 692, 0);
        let hz = f64::from(m.dot_clock) / (f64::from(m.htotal) * f64::from(m.vtotal));
        assert!((hz - 60.0).abs() < 0.01, "{hz}");
        assert!(m.hsync_start > m.width && m.hsync_end < m.htotal);
        assert!(m.vsync_start > m.height && m.vsync_end < m.vtotal);
    }
}
