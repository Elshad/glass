//! One command in the owner's shell, for an agent on the owner's own tools (`run_command`).
//! Off unless the owner turned `agent-shell` on: unlike the pointer and keyboard, a command
//! isn't seen on the screen, so viewers are only told what was run. An agent from another
//! device (a grant) gets it only if the owner let it in: an agent link made here, or their
//! account's passkey. Any other grant never does, whatever its scopes.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::computer::Refused;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// How much of each of stdout and stderr comes back: the end of it.
const KEEP: usize = 64 << 10;
/// How long output is still read after the shell exits (something it left running may
/// hold the pipe open for good).
const DRAIN: Duration = Duration::from_millis(300);

pub const OFF: &str = "Running commands is off on this computer. Its owner can turn it on in the Glass app \
(Settings › AI agents › Terminal commands) or with `glass config agent-shell on`. Until then, use a terminal \
window on the screen.";

/// The end of a stream, and how many bytes before it were let go.
#[derive(Default)]
struct Tail {
    kept: Vec<u8>,
    dropped: u64,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.kept.extend_from_slice(bytes);
        if self.kept.len() > 2 * KEEP {
            self.trim();
        }
    }

    fn trim(&mut self) {
        if self.kept.len() > KEEP {
            let cut = self.kept.len() - KEEP;
            self.kept.drain(..cut);
            self.dropped += cut as u64;
        }
    }
}

fn read_tail(mut from: impl AsyncRead + Unpin + Send + 'static) -> (Arc<Mutex<Tail>>, tokio::task::JoinHandle<()>) {
    let tail = Arc::new(Mutex::new(Tail::default()));
    let into = tail.clone();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        while let Ok(n) = from.read(&mut buf).await {
            if n == 0 {
                break;
            }
            into.lock().unwrap().push(&buf[..n]);
        }
    });
    (tail, task)
}

fn command(line: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(crate::terminal::shell_path());
    #[cfg(unix)]
    {
        // A login shell, so PATH is what the person's terminal has. Its own process group,
        // so what it started ends with it.
        c.args(["-l", "-c", line]).process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.args(["-NoLogo", "-NonInteractive", "-Command", line]).creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Ends the shell and what it started.
fn kill(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).output();
    }
    let _ = child.start_kill();
}

/// Whether commands may run here at all: the owner's switch, unless their organization
/// turned terminals off.
pub fn enabled() -> bool {
    crate::settings::load().agent_shell && crate::policy::load().allows("terminal")
}

/// Whether `actor` may run commands, or why not.
fn allowed(actor: &crate::grants::Actor) -> Result<(), Refused> {
    decide(actor, enabled())
}

/// `allowed`, given whether the owner's switch is on (and the organization allows it).
fn decide(actor: &crate::grants::Actor, on: bool) -> Result<(), Refused> {
    match actor {
        crate::grants::Actor::Agent(g) if !g.from_owner() => {
            Err(Refused("Running commands isn't available to agents on other devices.".into()))
        }
        _ if on => Ok(()),
        _ => Err(Refused(OFF.into())),
    }
}

pub async fn run(line: String, cwd: Option<String>, timeout_ms: Option<u64>, stdin: Option<String>) -> Result<Value, Refused> {
    allowed(&crate::grants::current())?;
    // Paused or stopped holds it; the person using the computer doesn't (it takes no input).
    crate::computer::may_act(true).await?;
    if line.trim().is_empty() {
        return Err(Refused("no command given".into()));
    }
    let timeout = timeout_ms.map_or(DEFAULT_TIMEOUT, Duration::from_millis).min(MAX_TIMEOUT);
    let dir = match cwd.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => match d.strip_prefix("~") {
            Some(rest) => crate::home().join(rest.trim_start_matches(['/', '\\'])),
            None => d.into(),
        },
        None => crate::home(),
    };
    if !dir.is_dir() {
        return Err(Refused(format!("no such folder: {}", dir.display())));
    }
    let shown: String = line.chars().take(200).collect();
    crate::computer::announce("run_command", shown, None);

    let mut child = command(&line)
        .current_dir(&dir)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Refused(format!("can't start the shell: {e}")))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        tokio::spawn(async move {
            let _ = pipe.write_all(text.as_bytes()).await;
        });
    }
    let (out, out_task) = read_tail(child.stdout.take().expect("piped"));
    let (err, err_task) = read_tail(child.stderr.take().expect("piped"));

    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        tokio::select! {
            s = child.wait() => break s.ok(),
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if let Err(stopped) = crate::computer::still_allowed() {
                    kill(&mut child);
                    let _ = child.wait().await;
                    return Err(stopped);
                }
                if started.elapsed() >= timeout {
                    timed_out = true;
                    kill(&mut child);
                    let _ = child.wait().await;
                    break None;
                }
            }
        }
    };
    let ms = started.elapsed().as_millis() as u64;
    let _ = tokio::time::timeout(DRAIN, async {
        let _ = out_task.await;
        let _ = err_task.await;
    })
    .await;
    let text = |tail: &Arc<Mutex<Tail>>| {
        let mut t = tail.lock().unwrap();
        t.trim();
        (String::from_utf8_lossy(&t.kept).into_owned(), t.dropped)
    };
    let (stdout, stdout_dropped) = text(&out);
    let (stderr, stderr_dropped) = text(&err);
    Ok(json!({
        "exit_code": status.and_then(|s| s.code()),
        "timed_out": timed_out,
        "timeout_ms": timeout.as_millis() as u64,
        "ms": ms,
        "stdout": stdout,
        "stdout_dropped": stdout_dropped,
        "stderr": stderr,
        "stderr_dropped": stderr_dropped,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_long_output_is_kept() {
        let mut t = Tail::default();
        for _ in 0..40 {
            t.push(&[b'a'; 8192]);
        }
        t.push(b"end");
        t.trim();
        assert_eq!(t.kept.len(), KEEP);
        assert!(t.kept.ends_with(b"end"));
        assert_eq!(t.dropped, 40 * 8192 + 3 - KEEP as u64);
    }

    #[test]
    fn who_may_run_commands() {
        use crate::grants::{ACCOUNT_DOMAIN, AGENT_LINK_DOMAIN, Actor, Grant};
        let linked = Actor::Agent(Grant { domain: AGENT_LINK_DOMAIN.into(), ..Grant::for_test(None) });
        let account = Actor::Agent(Grant { domain: ACCOUNT_DOMAIN.into(), ..Grant::for_test(None) });
        let other = Actor::Agent(Grant { domain: "agent.example".into(), ..Grant::for_test(None) });
        // The owner's own agents, agent links and the owner's account: when the switch is on.
        for a in [&Actor::Owner, &linked, &account] {
            assert!(decide(a, true).is_ok());
            assert_eq!(decide(a, false).unwrap_err().0, OFF);
        }
        // Any other agent from another device: never.
        assert!(decide(&other, true).is_err());
    }
}
