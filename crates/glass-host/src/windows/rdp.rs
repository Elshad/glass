//! Remote Desktop sessions. Glass runs in the session it was started in; when that is a
//! Remote Desktop session and its client disconnects (a closed window, a dropped VPN), the
//! session keeps running with no display: nothing to capture, nowhere for input to go.
//!
//! The service (`glass service install`, LocalSystem) moves such a session back to the
//! console, as `tscon <id> /dest:console` would, and locks it there, so Glass has a screen
//! again and the desktop isn't left open on the monitor. It does so only when nobody is
//! signed in at the console and exactly one disconnected session has a Glass host running.
//! Without the service, the host can only tell its viewers what happened.

use windows::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTS_PROCESS_INFOW, WTS_SESSION_INFOW, WTSConnectSessionW,
    WTSConnectState, WTSDisconnected, WTSEnumerateProcessesW, WTSEnumerateSessionsW, WTSFreeMemory,
    WTSQuerySessionInformationW,
};
use windows::core::{PCWSTR, PWSTR};

/// The flag the service starts `glass` with, in the session it moved, to lock it.
pub const LOCK_ARG: &str = "--glass-lock-session";

/// Locks the session this runs in (spawned by the service right after a move).
pub fn run_lock() -> anyhow::Result<()> {
    // SAFETY: no preconditions; fails harmlessly off the interactive desktop.
    unsafe { windows::Win32::System::Shutdown::LockWorkStation() }?;
    Ok(())
}

/// Tells viewers when this session loses its Remote Desktop client (and so its screen), and
/// again every minute while it stays that way, and when it's back.
pub fn watch(events: tokio::sync::broadcast::Sender<crate::control::ServerMsg>) {
    std::thread::spawn(move || {
        let mut since: Option<std::time::Instant> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let gone = own_session_disconnected();
            let msg = match (gone, since) {
                (true, None) => {
                    tracing::warn!("this session was disconnected (Remote Desktop closed, or another user took the console): no screen");
                    since = Some(std::time::Instant::now());
                    Some(gone_message())
                }
                (true, Some(at)) if at.elapsed() >= std::time::Duration::from_secs(60) => {
                    since = Some(std::time::Instant::now());
                    Some(gone_message())
                }
                (false, Some(_)) => {
                    tracing::info!("this session has a screen again");
                    since = None;
                    Some("The computer's screen is back.".to_string())
                }
                _ => None,
            };
            if let Some(msg) = msg {
                let _ = events.send(crate::control::ServerMsg::Notice { msg });
            }
        }
    });
}

fn gone_message() -> String {
    if super::service::status().ok().flatten() == Some(true) {
        "This Windows session lost its screen (its Remote Desktop window closed, or someone else took the computer). Unless someone is signed in at the computer, Glass is moving it back to the screen, locked.".into()
    } else {
        "This Windows session lost its screen (its Remote Desktop window closed, or someone else took the computer), so it ignores input. Reconnect over Remote Desktop, or run \"glass service install\" on the computer so Glass brings it back by itself.".into()
    }
}

/// Whether this process's own session has lost its client (disconnected).
pub fn own_session_disconnected() -> bool {
    connect_state(WTS_CURRENT_SESSION) == Some(WTSDisconnected)
}

fn connect_state(session: u32) -> Option<WTS_CONNECTSTATE_CLASS> {
    // SAFETY: the buffer comes from WTS and is freed with WTSFreeMemory.
    unsafe {
        let mut buf = PWSTR::null();
        let mut bytes = 0u32;
        WTSQuerySessionInformationW(None, session, WTSConnectState, &mut buf, &mut bytes).ok()?;
        if buf.is_null() {
            return None;
        }
        let state = (bytes as usize >= 4).then(|| WTS_CONNECTSTATE_CLASS(*(buf.0 as *const i32)));
        WTSFreeMemory(buf.0.cast());
        state
    }
}

/// Disconnected sessions (not session 0).
fn disconnected_sessions() -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: the array comes from WTS, is read within its count, and freed with WTSFreeMemory.
    unsafe {
        let mut info: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut count = 0u32;
        if WTSEnumerateSessionsW(None, 0, 1, &mut info, &mut count).is_err() || info.is_null() {
            return out;
        }
        for s in std::slice::from_raw_parts(info, count as usize) {
            if s.State == WTSDisconnected && s.SessionId != 0 {
                out.push(s.SessionId);
            }
        }
        WTSFreeMemory(info.cast());
    }
    out
}

/// Sessions with Glass (`exe`, or glassw.exe, the windowless app) running.
fn sessions_running(exe: &str) -> Vec<u32> {
    let mut out = Vec::new();
    // SAFETY: as above.
    unsafe {
        let mut info: *mut WTS_PROCESS_INFOW = std::ptr::null_mut();
        let mut count = 0u32;
        if WTSEnumerateProcessesW(None, 0, 1, &mut info, &mut count).is_err() || info.is_null() {
            return out;
        }
        for p in std::slice::from_raw_parts(info, count as usize) {
            if !p.pProcessName.is_null() && p.pProcessName.to_string().is_ok_and(|n| n.eq_ignore_ascii_case(exe) || n.eq_ignore_ascii_case("glassw.exe")) {
                out.push(p.SessionId);
            }
        }
        WTSFreeMemory(info.cast());
    }
    out
}

/// The session to move to the console, if there's exactly one: disconnected, with Glass in it.
pub fn stranded_session(exe: &str) -> Option<u32> {
    pick(&disconnected_sessions(), &sessions_running(exe))
}

fn pick(disconnected: &[u32], with_glass: &[u32]) -> Option<u32> {
    let mut found = disconnected.iter().copied().filter(|s| with_glass.contains(s));
    let one = found.next()?;
    found.next().is_none().then_some(one)
}

/// Connects `session` to the console (LocalSystem needs no password).
pub fn move_to_console(session: u32, console: u32) -> windows::core::Result<()> {
    // SAFETY: plain call; an empty password is what LocalSystem passes.
    unsafe { WTSConnectSessionW(session, console, PCWSTR(windows::core::w!("").as_ptr()), true) }
}

#[cfg(test)]
mod tests {
    use super::pick;

    #[test]
    fn only_one_disconnected_session_with_glass_is_moved() {
        assert_eq!(pick(&[3], &[3, 5]), Some(3));
        assert_eq!(pick(&[3, 4], &[4]), Some(4));
        assert_eq!(pick(&[3, 4], &[3, 4]), None); // ambiguous: leave them
        assert_eq!(pick(&[3], &[5]), None); // no Glass there
        assert_eq!(pick(&[], &[5]), None);
    }
}
