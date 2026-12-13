//! Whether this computer's screens are held on. By default they sleep as the user set, and
//! only someone viewing or recording holds them on (sleeping displays can't be captured).
//! `keep-screens-on` holds them on for as long as the host runs.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static VIEWING: AtomicBool = AtomicBool::new(false);

/// Capture started (`true`) or stopped.
pub fn viewing(on: bool) {
    VIEWING.store(on, Ordering::SeqCst);
    apply();
}

fn apply() {
    static ORDER: Mutex<()> = Mutex::new(());
    let _one_at_a_time = ORDER.lock().unwrap();
    crate::platform::screens_awake(VIEWING.load(Ordering::SeqCst) || crate::settings::load().keep_screens_on);
}

/// Follows `keep-screens-on` as it changes.
pub fn watch() {
    let _ = std::thread::Builder::new().name("glass-screens".into()).spawn(|| loop {
        apply();
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
}
