//! macOS-specific setup steps: Screen Recording and Accessibility (TCC) grants.

use std::time::{Duration, Instant};

use anyhow::Result;
use cliclack::{log, note, spinner};

use super::{agent, permissions};
use crate::status::{self, Status};

/// Screen Recording grants often only apply after a restart; nudge the agent this often.
const RESTART_EVERY: Duration = Duration::from_secs(8);
/// Each restart is a fresh launch, and every launch shows the system prompt again, so
/// stop nudging after a few tries instead of re-prompting forever (e.g. after "Deny").
const MAX_RESTARTS: u32 = 3;
/// How long Accessibility is waited for before asking what to do.
const ACCESSIBILITY_WAIT: Duration = Duration::from_secs(120);

pub async fn prepare() -> Result<()> {
    Ok(())
}

pub fn prepare_unattended() -> Vec<crate::setup::Need> {
    Vec::new()
}

/// No sudo involved on macOS.
pub fn try_tailscale_operator() -> bool {
    false
}

pub const TAILSCALE_START: &str = "Tailscale is installed but not running. Open the Tailscale app.";
pub const TAILSCALE_SIGN_IN: &str =
    "Tailscale isn't signed in. Click its icon in the menu bar and log in.";

/// macOS 15 renamed the Screen Recording pane.
fn screen_pane_name() -> &'static str {
    let major = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split('.')
                .next()?
                .trim()
                .parse::<u32>()
                .ok()
        })
        .unwrap_or(15);
    if major >= 15 {
        "Screen & System Audio Recording"
    } else {
        "Screen Recording"
    }
}

/// Where to allow screen capture, for messages.
pub fn screen_settings() -> String {
    format!(
        "System Settings › Privacy & Security › {}",
        screen_pane_name()
    )
}

/// Where to allow remote input, for messages.
pub fn input_settings() -> String {
    "System Settings › Privacy & Security › Accessibility".into()
}

/// Opens the panes on the Mac's screen, so whoever is there (or controlling it) can click.
pub fn permission_needs(status: &Status) -> Vec<crate::setup::Need> {
    let mut needs = Vec::new();
    if !status.capturing {
        permissions::open_pane(permissions::SCREEN_RECORDING_PANE);
        needs.push(crate::setup::Need {
            step: "screen-recording",
            action: format!(
                "Allow \"glass\" in {} (opened on the Mac)",
                screen_settings()
            ),
            on_screen: true,
        });
    }
    if !status.accessibility {
        permissions::open_pane(permissions::ACCESSIBILITY_PANE);
        needs.push(crate::setup::Need {
            step: "accessibility",
            action: format!(
                "Allow \"glass\" in {} (opened on the Mac)",
                input_settings()
            ),
            on_screen: true,
        });
    }
    needs
}

pub fn permissions(status: Status) -> Result<()> {
    let status = screen_recording_step(status)?;
    accessibility_step(status)?;
    Ok(())
}

fn screen_recording_step(status: Status) -> Result<Status> {
    log::step("Screen Recording permission")?;
    if status.capturing {
        log::success("Already allowed")?;
        return Ok(status);
    }
    note(
        "Allow Glass to see your screen",
        "macOS will ask to let \"glass\" record this computer's screen.\n\
         Click Allow, or switch Glass on in the System Settings pane that opens.\n\
         If it asks to \"Quit & Reopen\", go ahead. Glass restarts itself.",
    )?;
    permissions::open_pane(permissions::SCREEN_RECORDING_PANE);
    loop {
        let sp = spinner();
        sp.start("Waiting for Screen Recording to be allowed");
        if let Some(s) = wait_for_capturing() {
            sp.stop("Screen Recording allowed, capturing your display");
            return Ok(s);
        }
        sp.error("Screen Recording still isn't allowed");
        log::warning(format!(
            "If you clicked Deny, switch Glass on in {}.\n\
             If it isn't listed, click + and choose ~/.glass/bin/glass.",
            screen_settings()
        ))?;
        if !crate::setup::ask_retry("Allowed it?", "Quit setup (run `glass setup` again later)")? {
            // Leave the agent stopped so it doesn't keep prompting in the background.
            agent::stop();
            anyhow::bail!("Screen Recording isn't allowed yet; run `glass setup` again once it is");
        }
        // The grant may only apply to a fresh process.
        let _ = agent::restart();
    }
}

/// Waits for the agent to report it is capturing, restarting it at most `MAX_RESTARTS`
/// times. Returns `None` if it never does.
fn wait_for_capturing() -> Option<Status> {
    wait_with_restarts(
        || status::read().filter(|s| s.is_fresh() && s.capturing),
        || {
            let _ = agent::restart();
        },
        RESTART_EVERY,
        Duration::from_millis(500),
    )
}

/// Polls `ready` every `tick`, calling `restart` each `restart_every` until it has done so
/// `MAX_RESTARTS` times; gives up one interval after the last restart.
fn wait_with_restarts<T>(
    mut ready: impl FnMut() -> Option<T>,
    mut restart: impl FnMut(),
    restart_every: Duration,
    tick: Duration,
) -> Option<T> {
    let mut restarts = 0;
    let mut last_restart = Instant::now();
    loop {
        if let Some(value) = ready() {
            return Some(value);
        }
        if last_restart.elapsed() > restart_every {
            if restarts == MAX_RESTARTS {
                return None;
            }
            restart();
            restarts += 1;
            last_restart = Instant::now();
        }
        std::thread::sleep(tick);
    }
}

fn accessibility_step(status: Status) -> Result<Status> {
    log::step("Accessibility permission (mouse and keyboard)")?;
    if status.accessibility {
        log::success("Already allowed")?;
        return Ok(status);
    }
    note(
        "Allow Glass to control the mouse and keyboard",
        "In the Accessibility pane that opens, switch Glass on.\n\
         If it isn't listed, click + and choose ~/.glass/bin/glass.",
    )?;
    permissions::open_pane(permissions::ACCESSIBILITY_PANE);
    loop {
        let sp = spinner();
        sp.start("Waiting for Accessibility to be allowed");
        let allowed = wait_until(
            || status::read().filter(|s| s.is_fresh() && s.accessibility),
            ACCESSIBILITY_WAIT,
            Duration::from_millis(500),
        );
        if let Some(s) = allowed {
            sp.stop("Accessibility allowed, remote mouse and keyboard enabled");
            return Ok(s);
        }
        sp.error("Accessibility still isn't allowed");
        log::warning(format!(
            "Switch Glass on in {}.\n\
             If it isn't listed, click + and choose ~/.glass/bin/glass.",
            input_settings()
        ))?;
        if !crate::setup::ask_retry("Allowed it?", "Quit setup (run `glass setup` again later)")? {
            // Leave the agent stopped so it doesn't keep prompting in the background.
            agent::stop();
            anyhow::bail!("Accessibility isn't allowed yet; run `glass setup` again once it is");
        }
    }
}

/// Polls `ready` every `tick` until it says yes, for at most `limit`.
fn wait_until<T>(mut ready: impl FnMut() -> Option<T>, limit: Duration, tick: Duration) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(value) = ready() {
            return Some(value);
        }
        if start.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(tick);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const EVERY: Duration = Duration::from_millis(15);
    const TICK: Duration = Duration::from_millis(1);

    #[test]
    fn already_allowed_needs_no_restart() {
        let restarts = Cell::new(0);
        assert_eq!(
            wait_with_restarts(
                || Some(()),
                || restarts.set(restarts.get() + 1),
                EVERY,
                TICK
            ),
            Some(())
        );
        assert_eq!(restarts.get(), 0);
    }

    #[test]
    fn allowed_after_a_restart_stops_waiting() {
        let restarts = Cell::new(0);
        let got = wait_with_restarts(
            || (restarts.get() >= 1).then_some("capturing"),
            || restarts.set(restarts.get() + 1),
            EVERY,
            TICK,
        );
        assert_eq!(got, Some("capturing"));
        assert_eq!(restarts.get(), 1);
    }

    #[test]
    fn waiting_for_accessibility_gives_up_in_the_end() {
        assert_eq!(wait_until(|| Some(1), EVERY, TICK), Some(1));
        let mut looks = 0;
        let got = wait_until(
            || {
                looks += 1;
                (looks == 3).then_some("allowed")
            },
            Duration::from_secs(5),
            TICK,
        );
        assert_eq!(got, Some("allowed"));
        assert_eq!(wait_until(|| None::<()>, EVERY, TICK), None);
    }

    /// "Deny": every restart re-shows the macOS prompt, so it must stop after a few.
    #[test]
    fn denied_gives_up_after_max_restarts() {
        let restarts = Cell::new(0);
        let started = Instant::now();
        let got: Option<()> =
            wait_with_restarts(|| None, || restarts.set(restarts.get() + 1), EVERY, TICK);
        assert_eq!(got, None);
        assert_eq!(restarts.get(), MAX_RESTARTS);
        assert!(
            started.elapsed() < EVERY * (MAX_RESTARTS + 3),
            "gave up promptly"
        );
    }
}
