//! A shell on the host for the owner, in the viewer (xterm.js), over the control stream.
//! The shell runs in a pseudo-terminal as this user, in the home folder; it ends when the
//! viewer closes it or the session ends.

use std::fs::File;
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::control::ServerMsg;

#[cfg(windows)]
mod conpty;
#[cfg(windows)]
use conpty::{Child, login_shell};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ClientTerm {
    Open {
        cols: u16,
        rows: u16,
        /// The viewer's number for this shell, repeated on what comes from it, so it can tell
        /// an old shell's last words from the new one's. (Older viewers don't send one.)
        #[serde(default)]
        shell: u64,
    },
    /// Keystrokes, base64.
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ServerTerm {
    /// Output, base64.
    Output {
        data: String,
        #[serde(skip_serializing_if = "is_zero")]
        shell: u64,
    },
    Exit {
        code: Option<i32>,
        #[serde(skip_serializing_if = "is_zero")]
        shell: u64,
    },
}

/// A viewer that didn't number its shell gets the messages it always did.
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A pty on Unix, a ConPTY on Windows.
pub const SUPPORTED: bool = true;

/// A login shell on Unix; PowerShell without its banner on Windows.
#[cfg(unix)]
const SHELL_ARGS: &[&str] = &["-l"];
#[cfg(windows)]
const SHELL_ARGS: &[&str] = &["-NoLogo"];

/// Output is sent in pieces of at most this many bytes.
const CHUNK: usize = 16 << 10;
/// How often a shell whose terminal has closed is looked at, until it exits.
const EXIT_CHECK: std::time::Duration = std::time::Duration::from_millis(20);

/// The shell commands run in: the user's login shell, or PowerShell on Windows.
pub(crate) fn shell_path() -> String {
    login_shell()
}

/// A shell in a pseudo-terminal.
struct Shell {
    master: File,
    child: Arc<Mutex<Child>>,
    /// For resizing, while it's open; closed once the shell exits.
    #[cfg(windows)]
    console: Arc<Mutex<Option<conpty::Console>>>,
}

#[cfg(unix)]
impl Shell {
    fn spawn(program: &str, args: &[&str], cols: u16, rows: u16) -> Result<(Self, File)> {
        let (master, slave) = openpty(cols, rows)?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(crate::home())
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // A new session with the pty as its controlling terminal, so job control and
        // Ctrl+C work like in any terminal.
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().with_context(|| format!("start {program}"))?;
        let master = File::from(master);
        let reader = master.try_clone()?;
        Ok((
            Self {
                master,
                child: Arc::new(Mutex::new(child)),
            },
            reader,
        ))
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        let ws = winsize(cols, rows);
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) } < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

#[cfg(unix)]
fn openpty(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (0, 0);
    let mut ws = winsize(cols, rows);
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    };
    if r < 0 {
        return Err(std::io::Error::last_os_error()).context("openpty");
    }
    unsafe {
        // The shell gets the slave side as stdio only.
        libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
        Ok((OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)))
    }
}

/// The user's login shell.
#[cfg(unix)]
fn login_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| std::path::Path::new(s).exists())
        .or_else(|| {
            ["/bin/zsh", "/bin/bash", "/bin/sh"]
                .into_iter()
                .find(|s| std::path::Path::new(s).exists())
                .map(String::from)
        })
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Reads the pty until the shell exits, then reports its exit code.
fn pump(mut reader: File, child: Arc<Mutex<Child>>, out: UnboundedSender<ServerMsg>, shell: u64) {
    let mut buf = vec![0u8; CHUNK];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let data = B64.encode(&buf[..n]);
                if out.send(ServerMsg::Term(ServerTerm::Output { data, shell })).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // EIO once the shell (the last holder of the slave side) has exited.
            Err(_) => break,
        }
    }
    // A shell can close its terminal and go on running. The lock isn't held while it does:
    // ending that shell (`Drop for Shell`) needs it, on the task reading the viewer's messages.
    let code = loop {
        let status = child.lock().unwrap().try_wait();
        match status {
            Ok(Some(status)) => break status.code(),
            Ok(None) if out.is_closed() => return,
            Ok(None) => std::thread::sleep(EXIT_CHECK),
            Err(_) => break None,
        }
    };
    let _ = out.send(ServerMsg::Term(ServerTerm::Exit { code, shell }));
}

/// One session's shell, if it opened one. Dropping it ends the shell.
#[derive(Default)]
pub struct Session {
    shell: Option<Shell>,
}

impl Session {
    /// Handles one message; output goes to `out`.
    pub fn handle(&mut self, msg: ClientTerm, out: UnboundedSender<ServerMsg>) -> Result<()> {
        match msg {
            ClientTerm::Open { cols, rows, shell: id } => {
                // One shell per session: opening again starts a fresh one.
                self.shell = None;
                let shell = login_shell();
                let (s, reader) = Shell::spawn(&shell, SHELL_ARGS, cols, rows)?;
                let child = s.child.clone();
                std::thread::spawn(move || pump(reader, child, out, id));
                tracing::info!("terminal: started {shell}");
                self.shell = Some(s);
            }
            ClientTerm::Input { data } => {
                let shell = self.shell.as_mut().context("no terminal open")?;
                let bytes = B64.decode(data.as_bytes()).context("bad terminal input")?;
                shell.master.write_all(&bytes)?;
            }
            ClientTerm::Resize { cols, rows } => {
                if let Some(s) = &self.shell {
                    s.resize(cols, rows)?;
                }
            }
            ClientTerm::Close => self.shell = None,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerMsg>,
    ) -> (String, Option<i32>) {
        let mut text = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(ServerMsg::Term(ServerTerm::Output { data, .. })) => {
                    text.extend(B64.decode(data).unwrap())
                }
                Ok(ServerMsg::Term(ServerTerm::Exit { code, .. })) => {
                    return (String::from_utf8_lossy(&text).into_owned(), code);
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        panic!("no exit; got {:?}", String::from_utf8_lossy(&text));
    }

    #[test]
    #[cfg(unix)]
    fn runs_a_program_in_a_pty() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shell, reader) = Shell::spawn(
            "/bin/sh",
            &["-c", "stty size; printf glass-ok; exit 3"],
            100,
            30,
        )
        .unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 0));
        let (text, code) = collect(&mut rx);
        assert!(text.contains("30 100"), "{text:?}");
        assert!(text.contains("glass-ok"), "{text:?}");
        assert_eq!(code, Some(3));
        drop(shell);
    }

    #[test]
    #[cfg(unix)]
    fn input_reaches_the_shell() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut shell, reader) = Shell::spawn("/bin/sh", &[], 80, 24).unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 0));
        shell.resize(120, 40).unwrap();
        shell
            .master
            .write_all(b"stty size; echo done-$((40+2)); exit\n")
            .unwrap();
        let (text, _) = collect(&mut rx);
        assert!(text.contains("40 120"), "{text:?}");
        assert!(text.contains("done-42"), "{text:?}");
    }

    /// What a ConPTY drew, without its escape sequences or any whitespace: it moves the
    /// cursor rather than printing runs of spaces.
    #[cfg(windows)]
    fn plain(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => match chars.next() {
                    Some('[') => {
                        chars.find(|c| ('@'..='~').contains(c));
                    }
                    Some(']') => {
                        chars.find(|&c| c == '\x07' || c == '\x1b');
                    }
                    _ => {}
                },
                c if c.is_whitespace() => {}
                c => out.push(c),
            }
        }
        out
    }

    #[test]
    #[cfg(windows)]
    fn runs_a_program_in_a_conpty() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shell, reader) = Shell::spawn(
            "cmd.exe",
            &["/c", "mode con & echo glass-ok & exit 3"],
            100,
            30,
        )
        .unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 0));
        let (text, code) = collect(&mut rx);
        let text = plain(&text);
        assert!(text.contains("Lines:30"), "{text:?}");
        assert!(text.contains("Columns:100"), "{text:?}");
        assert!(text.contains("glass-ok"), "{text:?}");
        assert_eq!(code, Some(3));
        drop(shell);
    }

    #[test]
    #[cfg(windows)]
    fn input_reaches_the_shell() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (mut shell, reader) = Shell::spawn("cmd.exe", &[], 80, 24).unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 0));
        shell.resize(120, 40).unwrap();
        // Enter is a carriage return, as a terminal sends it.
        shell
            .master
            .write_all(b"set /a x=40+2\rmode con\recho done-%x%\rexit\r")
            .unwrap();
        let (text, code) = collect(&mut rx);
        let text = plain(&text);
        assert!(text.contains("Lines:40"), "{text:?}");
        assert!(text.contains("Columns:120"), "{text:?}");
        assert!(text.contains("done-42"), "{text:?}");
        assert_eq!(code, Some(0));
    }

    #[test]
    fn messages_parse() {
        let m: ClientTerm = serde_json::from_str(r#"{"op":"open","cols":80,"rows":24}"#).unwrap();
        assert!(matches!(m, ClientTerm::Open { cols: 80, rows: 24, shell: 0 }), "as older viewers send it");
        let s =
            serde_json::to_string(&ServerMsg::Term(ServerTerm::Exit { code: Some(0), shell: 0 })).unwrap();
        assert_eq!(s, r#"{"t":"term","op":"exit","code":0}"#, "as older viewers read it");
        let m: ClientTerm = serde_json::from_str(r#"{"op":"open","cols":80,"rows":24,"shell":7}"#).unwrap();
        assert!(matches!(m, ClientTerm::Open { shell: 7, .. }));
        let s =
            serde_json::to_string(&ServerMsg::Term(ServerTerm::Exit { code: None, shell: 7 })).unwrap();
        assert_eq!(s, r#"{"t":"term","op":"exit","code":null,"shell":7}"#);
    }

    /// Reads what a numbered shell says until it exits; the number on all of it.
    fn numbers_on(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ServerMsg>) -> Vec<u64> {
        let mut seen = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(ServerMsg::Term(ServerTerm::Output { shell, .. })) => seen.push(shell),
                Ok(ServerMsg::Term(ServerTerm::Exit { shell, .. })) => {
                    seen.push(shell);
                    return seen;
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        panic!("no exit; got {seen:?}");
    }

    #[test]
    #[cfg(unix)]
    fn each_shell_says_which_it_is() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shell, reader) = Shell::spawn("/bin/sh", &["-c", "printf hi"], 80, 24).unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 7));
        let seen = numbers_on(&mut rx);
        assert!(seen.len() >= 2 && seen.iter().all(|&n| n == 7), "{seen:?}");
        drop(shell);
    }

    #[test]
    #[cfg(unix)]
    fn a_shell_that_closed_its_terminal_doesnt_hold_up_ending_it() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (shell, reader) = Shell::spawn("/bin/sh", &["-c", "exec 0<&- 1>&- 2>&-; exec sleep 30"], 80, 24).unwrap();
        let child = shell.child.clone();
        std::thread::spawn(move || pump(reader, child, tx, 3));
        // Long enough for the pump to see its terminal close and start waiting.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let start = std::time::Instant::now();
        drop(shell);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        assert_eq!(numbers_on(&mut rx).last(), Some(&3), "and its exit is still reported");
    }
}
