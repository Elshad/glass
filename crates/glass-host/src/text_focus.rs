//! Whether a text field has the keyboard, for viewers on phones and tablets: they bring up
//! their on-screen keyboard when one does (a tap on a search box, Tab into a form) and put
//! it away when it stops. Asked of Accessibility (macOS) or UI Automation (Windows) a
//! moment after the viewer clicks or types, since either can move the focus; told only
//! when it changes. Linux can't say.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::control::ServerMsg;

/// When, after a click or key, the focus is asked about: most apps have moved it within
/// a frame or two; web pages and slow apps a little later. Each look is cheap, and the
/// viewer is told as soon as one finds a change.
const LOOKS_MS: [u64; 3] = [20, 120, 450];

const UNKNOWN: u8 = 0;
const NO: u8 = 1;
const YES: u8 = 2;

/// One viewer's interest in the focus, and what it was last told.
#[derive(Default)]
pub struct Watch {
    /// The viewer asked (`watchTextFocus`).
    on: AtomicBool,
    /// Bumped by each click or key: older looks give way to the newest.
    press: AtomicU64,
    told: AtomicU8,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.set(false);
    }
}

impl Watch {
    pub fn set(&self, on: bool) {
        if self.on.swap(on, Ordering::Relaxed) != on {
            #[cfg(target_os = "macos")]
            crate::platform::ax::hold_chromium(on);
        }
        // Asking again starts fresh: the next look is told whatever it finds.
        self.told.store(UNKNOWN, Ordering::Relaxed);
    }

    /// The viewer pressed or released a button or key: look at the focus right away and
    /// again a little later (a newer press takes over from this one).
    pub fn poke(self: &Arc<Self>, tx: &mpsc::UnboundedSender<ServerMsg>) {
        if !self.on.load(Ordering::Relaxed) {
            return;
        }
        let press = self.press.fetch_add(1, Ordering::AcqRel) + 1;
        let watch = self.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let mut at = 0;
            for ms in LOOKS_MS {
                tokio::time::sleep(Duration::from_millis(ms - at)).await;
                at = ms;
                if watch.press.load(Ordering::Acquire) != press {
                    return;
                }
                // Accessibility waits on the focused app, which may be slow to answer.
                let Ok(Some(on)) = tokio::task::spawn_blocking(takes_text).await else { continue };
                let now = if on { YES } else { NO };
                if watch.told.swap(now, Ordering::Relaxed) != now {
                    let _ = tx.send(ServerMsg::TextFocus { on });
                }
            }
        });
    }
}

/// Whether what has the keyboard takes typing; `None` when that can't be told.
fn takes_text() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        crate::platform::ax::focus_takes_text()
    }
    #[cfg(windows)]
    {
        crate::platform::uia::focus_takes_text()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}
