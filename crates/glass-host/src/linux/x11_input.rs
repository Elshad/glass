//! Input on X11 through the XTEST extension. Unlike uinput it needs no device access, and
//! it reaches X servers that have no kernel input devices at all (xrdp, Xvnc, Xvfb).
//!
//! Text is typed as any characters, not only the keyboard layout's: a character the
//! keymap has is its key (with Shift for its second level); any other (ə, ş, Cyrillic,
//! emoji) is put on a spare keycode for the moment (`ChangeKeyboardMapping`), then
//! pressed, as `xdotool type` does.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// X keycodes are evdev codes plus this for the main block of the keyboard, under both
/// keycode sets in use (evdev, and the older xfree86 one that xrdp still has).
const EVDEV_OFFSET: u16 = 8;

/// From this evdev code up the two keycode sets disagree (arrows, Home, Delete, right-hand
/// modifiers, media keys), so those keys are found in the server's keymap by keysym.
const FIRST_EXTENDED: u16 = 96;

/// evdev code → the keysym(s) such a key carries, for every extended key in `keymap`.
const EXTENDED: &[(u16, &[u32])] = &[
    (96, &[0xff8d]),          // KP_Enter
    (97, &[0xffe4]),          // Control_R
    (98, &[0xffaf]),          // KP_Divide
    (100, &[0xffea, 0xfe03]), // Alt_R, or ISO_Level3_Shift where it is AltGr
    (102, &[0xff50]),         // Home
    (103, &[0xff52]),         // Up
    (104, &[0xff55]),         // Prior
    (105, &[0xff51]),         // Left
    (106, &[0xff53]),         // Right
    (107, &[0xff57]),         // End
    (108, &[0xff54]),         // Down
    (109, &[0xff56]),         // Next
    (110, &[0xff63]),         // Insert
    (111, &[0xffff]),         // Delete
    (113, &[0x1008_ff12]),    // XF86AudioMute
    (114, &[0x1008_ff11]),    // XF86AudioLowerVolume
    (115, &[0x1008_ff13]),    // XF86AudioRaiseVolume
    (117, &[0xffbd]),         // KP_Equal
    (125, &[0xffeb]),         // Super_L
    (126, &[0xffec]),         // Super_R
    (183, &[0xffca]),         // F13
    (184, &[0xffcb]),         // F14
    (185, &[0xffcc]),         // F15
    (186, &[0xffcd]),         // F16
    (187, &[0xffce]),         // F17
    (188, &[0xffcf]),         // F18
    (189, &[0xffd0]),         // F19
    (190, &[0xffd1]),         // F20
];

/// Spare keycodes (no keysyms in the keymap) used in turn for characters the keymap lacks.
/// Several, so a key just pressed keeps its character while an app reads the press.
const MAX_SPARES: usize = 8;
const SHIFT_L: u32 = 0xffe1;
/// Between typed characters: apps drop bursts of synthetic keys.
const CHAR_PAUSE: Duration = Duration::from_millis(2);

/// The X keysym that types `c`: Latin-1 is its code, the rest Unicode keysyms.
fn keysym_of(c: char) -> u32 {
    match c {
        '\n' | '\r' => 0xff0d, // Return
        '\t' => 0xff09,        // Tab
        '\u{8}' => 0xff08,     // BackSpace
        c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u32,
        c => 0x0100_0000 | c as u32,
    }
}

/// The keymap is read again after this long: xrdp replaces it when a client connects.
const KEYMAP_AGE: Duration = Duration::from_secs(5);

/// Whether the X server accepts synthetic input.
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| X11Input::open().is_some())
}

pub struct X11Input {
    conn: RustConnection,
    root: xproto::Window,
    /// Extended keys' X keycodes by evdev code, and when they were looked up.
    extended: Option<(Instant, HashMap<u16, u8>)>,
    /// Spare keycodes put to use for typing, with the keysym each has now; the next to
    /// reuse is `next_spare`. Given back (no keysyms) on drop.
    spares: Vec<(u8, u32)>,
    next_spare: usize,
}

impl X11Input {
    pub fn open() -> Option<Self> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        conn.extension_information(xtest::X11_EXTENSION_NAME).ok()??;
        conn.xtest_get_version(2, 2).ok()?.reply().ok()?;
        let root = conn.setup().roots[screen].root;
        Some(Self { conn, root, extended: None, spares: Vec::new(), next_spare: 0 })
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
        let sent = self
            .conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)
            .map(drop)
            .map_err(anyhow::Error::from)
            .and_then(|()| Ok(self.conn.flush()?));
        if let Err(e) = sent {
            tracing::warn!("input: XTEST failed: {e:#}");
        }
    }

    /// Where the server's keymap puts each extended key (its first keysym decides).
    fn read_extended(&self) -> Option<HashMap<u16, u8>> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self.conn.get_keyboard_mapping(min, max - min + 1).ok()?.reply().ok()?;
        let per = map.keysyms_per_keycode.max(1) as usize;
        let firsts: Vec<u32> = map.keysyms.chunks(per).map(|k| k[0]).collect();
        Some(
            EXTENDED
                .iter()
                .filter_map(|&(evdev, keysyms)| {
                    let at = firsts.iter().position(|k| keysyms.contains(k))?;
                    Some((evdev, min + at as u8))
                })
                .collect(),
        )
    }

    fn keycode(&mut self, evdev: u16) -> Option<u8> {
        if evdev < FIRST_EXTENDED {
            return u8::try_from(evdev + EVDEV_OFFSET).ok();
        }
        if self.extended.as_ref().is_none_or(|(at, _)| at.elapsed() > KEYMAP_AGE) {
            self.extended = Some((Instant::now(), self.read_extended().unwrap_or_default()));
        }
        // A key the keymap doesn't have is dropped: guessing its code would press another.
        self.extended.as_ref()?.1.get(&evdev).copied()
    }

    /// Types `text`, any characters (see the module's docs). False when the keymap can't
    /// be read or changed.
    pub fn type_text(&mut self, text: &str) -> bool {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let Some(map) = self.conn.get_keyboard_mapping(min, max - min + 1).ok().and_then(|c| c.reply().ok()) else {
            return false;
        };
        let per = (map.keysyms_per_keycode as usize).max(1);
        let keys: Vec<&[u32]> = map.keysyms.chunks(per).collect();
        let shift = keys.iter().position(|k| k[0] == SHIFT_L).map(|i| min + i as u8);
        // The keymap may have been replaced since (xrdp does when a client connects): a spare
        // still holding its keysym is kept, one emptied is free again, one given a real key
        // is no longer ours.
        self.spares.retain_mut(|(code, sym)| match keys.get(code.wrapping_sub(min) as usize) {
            Some(k) if k[0] == *sym => true,
            Some(k) if k.iter().all(|&s| s == 0) => {
                *sym = 0;
                true
            }
            _ => false,
        });
        // The keymap's own key for `sym` and whether it needs Shift (level 2).
        let find = |sym: u32| {
            keys.iter().enumerate().find_map(|(i, k)| {
                let code = min + i as u8;
                if self.spares.iter().any(|&(spare, _)| spare == code) {
                    return None;
                }
                if k[0] == sym {
                    Some((code, false))
                } else if k.get(1) == Some(&sym) && shift.is_some() {
                    Some((code, true))
                } else {
                    None
                }
            })
        };
        let mut plan = Vec::new();
        for c in text.chars() {
            let sym = keysym_of(c);
            plan.push((sym, find(sym)));
        }
        // Keycodes with no keysyms at all, highest first: free to borrow.
        if self.spares.is_empty() {
            self.spares = (0..keys.len())
                .rev()
                .filter(|&i| keys[i].iter().all(|&k| k == 0))
                .take(MAX_SPARES)
                .map(|i| (min + i as u8, 0))
                .collect();
        }

        for (sym, key) in plan {
            let (code, shifted) = match key {
                Some(key) => key,
                None => match self.spare_for(sym, per) {
                    Some(code) => (code, false),
                    None => {
                        tracing::debug!("input: no spare keycode to type U+{:04X}", sym & 0xff_ffff);
                        continue;
                    }
                },
            };
            if shifted && let Some(shift) = shift {
                self.fake(xproto::KEY_PRESS_EVENT, shift, 0, 0);
            }
            self.fake(xproto::KEY_PRESS_EVENT, code, 0, 0);
            self.fake(xproto::KEY_RELEASE_EVENT, code, 0, 0);
            if shifted && let Some(shift) = shift {
                self.fake(xproto::KEY_RELEASE_EVENT, shift, 0, 0);
            }
            std::thread::sleep(CHAR_PAUSE);
        }
        true
    }

    /// A spare keycode that types `sym` now: one already set to it, else the next in turn.
    fn spare_for(&mut self, sym: u32, per: usize) -> Option<u8> {
        if let Some(&(code, _)) = self.spares.iter().find(|&&(_, s)| s == sym) {
            return Some(code);
        }
        if self.spares.is_empty() {
            return None;
        }
        let at = self.next_spare % self.spares.len();
        self.next_spare = at + 1;
        let code = self.spares[at].0;
        // Every level the same keysym, so Shift or Caps Lock held don't change it.
        let syms = vec![sym; per.max(2)];
        let changed = self
            .conn
            .change_keyboard_mapping(1, code, syms.len() as u8, &syms)
            .map_err(anyhow::Error::from)
            .and_then(|c| Ok(c.check()?));
        if let Err(e) = changed {
            tracing::warn!("input: can't map a spare keycode: {e:#}");
            return None;
        }
        self.spares[at].1 = sym;
        Some(code)
    }

    /// Presses or releases a key, by evdev code.
    pub fn key(&mut self, evdev: u16, down: bool) {
        let Some(keycode) = self.keycode(evdev) else {
            return;
        };
        let kind = if down { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT };
        self.fake(kind, keycode, 0, 0);
    }

    /// Presses or releases a pointer button (1 left, 2 middle, 3 right).
    pub fn button(&self, button: u8, down: bool) {
        let kind = if down { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT };
        self.fake(kind, button, 0, 0);
    }

    /// Moves the pointer to a position on the root window.
    pub fn motion(&self, x: f64, y: f64) {
        let clamp = |v: f64| v.round().clamp(0.0, i16::MAX as f64) as i16;
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, clamp(x), clamp(y));
    }

    /// Wheel notches: X has no scroll axis in the core protocol, a notch is a click of
    /// button 4 (up), 5 (down), 6 (left) or 7 (right).
    pub fn scroll(&self, up: i32, right: i32) {
        for (notches, positive, negative) in [(up, 4, 5), (right, 7, 6)] {
            let button = if notches > 0 { positive } else { negative };
            for _ in 0..notches.unsigned_abs().min(50) {
                self.button(button, true);
                self.button(button, false);
            }
        }
    }
}

impl Drop for X11Input {
    /// Gives the borrowed keycodes back to the keymap (no keysyms again).
    fn drop(&mut self) {
        for &(code, sym) in &self.spares {
            if sym != 0 {
                let _ = self.conn.change_keyboard_mapping(1, code, 1, &[0]);
            }
        }
        let _ = self.conn.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first keysym the server's keymap has for `keycode`.
    fn keysym(input: &X11Input, keycode: u8) -> u32 {
        input.conn.get_keyboard_mapping(keycode, 1).unwrap().reply().unwrap().keysyms[0]
    }

    #[test]
    fn keysyms_of_characters() {
        assert_eq!(keysym_of('a'), 'a' as u32);
        assert_eq!(keysym_of('ü'), 0xfc, "Latin-1 is its own keysym");
        assert_eq!(keysym_of('ə'), 0x0100_0259);
        assert_eq!(keysym_of('ş'), 0x0100_015f);
        assert_eq!(keysym_of('😀'), 0x0101_f600);
        assert_eq!(keysym_of('\n'), 0xff0d);
    }

    #[test]
    #[ignore = "needs an X server; changes a spare keycode and gives it back"]
    fn spare_keycodes_carry_any_character() {
        let mut input = X11Input::open().expect("an X server with XTEST");
        let per = input.conn.get_keyboard_mapping(input.conn.setup().min_keycode, 1).unwrap().reply().unwrap().keysyms_per_keycode as usize;
        input.type_text(""); // finds the spares
        assert!(!input.spares.is_empty(), "the keymap has no free keycode");
        let code = input.spare_for(keysym_of('ə'), per).unwrap();
        assert_eq!(keysym(&input, code), 0x0100_0259);
        assert_eq!(input.spare_for(keysym_of('ə'), per), Some(code), "reused");
        drop(input);
        let input = X11Input::open().unwrap();
        assert_eq!(keysym(&input, code), 0, "given back");
    }

    #[test]
    #[ignore = "needs an X server; moves the pointer and puts it back"]
    fn reaches_the_x_server() {
        let mut input = X11Input::open().expect("an X server with XTEST");
        // Main-block keys sit at evdev + 8 under either keycode set.
        let a = input.keycode(30).unwrap();
        assert_eq!(keysym(&input, a), 'a' as u32);
        // Extended keys are wherever the keymap has their keysym.
        for (evdev, want) in [(103, 0xff52), (111, 0xffff), (125, 0xffeb)] {
            let keycode = input.keycode(evdev).unwrap_or_else(|| panic!("no key for evdev {evdev}"));
            assert_eq!(keysym(&input, keycode), want, "evdev {evdev}");
        }

        let at = |input: &X11Input| {
            let p = input.conn.query_pointer(input.root).unwrap().reply().unwrap();
            (p.root_x, p.root_y)
        };
        let before = at(&input);
        input.motion(123.0, 45.0);
        assert_eq!(at(&input), (123, 45));
        input.motion(before.0 as f64, before.1 as f64);
        assert_eq!(at(&input), before);
    }
}
