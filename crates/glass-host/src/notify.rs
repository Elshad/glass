//! Talking to the person at the computer: notifications, yes/no prompts and a text box.
//! macOS uses AppleScript (works from the background service, no app bundle needed);
//! Linux uses notify-send, with zenity or kdialog for prompts; Windows uses PowerShell (a
//! toast, a message box, an input box). Test mode never shows any.

use std::time::Duration;

/// A notification; fire and forget.
pub fn notify(title: &str, body: &str) {
    if cfg!(test) || crate::testmode::enabled() {
        crate::testmode::record_notification(title, body);
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification {} with title {}",
            applescript_string(body),
            applescript_string(title)
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args(["--app-name=Glass", title, body])
            .spawn();
    }
    #[cfg(windows)]
    crate::platform::toast::show(title, body);
}

/// Asks a yes/no question; `Some(true)` for `yes`, `Some(false)` for `no`, `None` if
/// nobody answered within `timeout` or no prompt could be shown.
pub async fn confirm(title: &str, body: &str, yes: &str, no: &str, timeout: Duration) -> Option<bool> {
    if cfg!(test) || crate::testmode::enabled() {
        return None; // tests decide through the approval queue instead
    }
    let secs = timeout.as_secs().max(1);
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display dialog {} with title {} buttons {{{}, {}}} default button {} cancel button {} giving up after {secs} with icon caution",
            applescript_string(body),
            applescript_string(title),
            applescript_string(no),
            applescript_string(yes),
            applescript_string(yes),
            applescript_string(no),
        );
        let out = tokio::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        if text.contains("gave up:true") {
            return None;
        }
        // The cancel button exits non-zero ("User canceled").
        return Some(out.status.success() && text.contains(&format!("button returned:{yes}")));
    }
    #[cfg(target_os = "linux")]
    {
        if crate::platform::has_command("zenity") {
            let status = tokio::process::Command::new("zenity")
                .args([
                    "--question",
                    &format!("--title={title}"),
                    &format!("--text={body}"),
                    &format!("--ok-label={yes}"),
                    &format!("--cancel-label={no}"),
                    &format!("--timeout={secs}"),
                ])
                .status()
                .await
                .ok()?;
            return match status.code() {
                Some(0) => Some(true),
                Some(1) => Some(false),
                _ => None, // 5: timed out
            };
        }
        if crate::platform::has_command("notify-send") {
            // libnotify 0.7.9+: actions, printed when clicked.
            let child = tokio::process::Command::new("notify-send")
                .args([
                    "--app-name=Glass",
                    "--urgency=critical",
                    "--wait",
                    &format!("--action=yes={yes}"),
                    &format!("--action=no={no}"),
                    title,
                    body,
                ])
                .kill_on_drop(true)
                .output();
            let out = tokio::time::timeout(timeout, child).await.ok()?.ok()?;
            return match String::from_utf8_lossy(&out.stdout).trim() {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            };
        }
        let _ = (title, body, yes, no, secs);
        None
    }
    #[cfg(windows)]
    {
        use crate::platform::ps_string;
        // Yes/No, a question icon, on top of other windows (MB_SYSTEMMODAL); -1 on timeout.
        let script = format!(
            "(New-Object -ComObject WScript.Shell).Popup({}, {secs}, {}, 4 + 32 + 4096)",
            ps_string(&format!("{body}\n\nYes: {yes}\nNo: {no}")),
            ps_string(title),
        );
        let out = tokio::process::Command::from(crate::platform::powershell(&script))
            .output()
            .await
            .ok()?;
        match String::from_utf8_lossy(&out.stdout).trim() {
            "6" => Some(true),
            "7" => Some(false),
            _ => None,
        }
    }
}

/// Three choices (`buttons`: the default first, the cancel one last); the index picked, or
/// `None` if nobody answered in time or there's no way to ask.
pub async fn choose(title: &str, body: &str, buttons: [&str; 3], timeout: Duration) -> Option<usize> {
    if cfg!(test) || crate::testmode::enabled() {
        return None;
    }
    let secs = timeout.as_secs().max(1);
    let [first, second, last] = buttons;
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display dialog {} with title {} buttons {{{}, {}, {}}} default button {} cancel button {} giving up after {secs} with icon caution",
            applescript_string(body),
            applescript_string(title),
            applescript_string(last),
            applescript_string(second),
            applescript_string(first),
            applescript_string(first),
            applescript_string(last),
        );
        let out = tokio::process::Command::new("osascript").args(["-e", &script]).output().await.ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        if text.contains("gave up:true") {
            return None;
        }
        if !out.status.success() {
            return Some(2); // the cancel button
        }
        return buttons.iter().position(|b| text.contains(&format!("button returned:{b}")));
    }
    #[cfg(target_os = "linux")]
    {
        if crate::platform::has_command("zenity") {
            // The extra button prints its label and exits 1, like the cancel button.
            let out = tokio::process::Command::new("zenity")
                .args([
                    "--question",
                    &format!("--title={title}"),
                    &format!("--text={body}"),
                    &format!("--ok-label={first}"),
                    &format!("--extra-button={second}"),
                    &format!("--cancel-label={last}"),
                    &format!("--timeout={secs}"),
                ])
                .output()
                .await
                .ok()?;
            return match out.status.code() {
                Some(0) => Some(0),
                Some(1) if String::from_utf8_lossy(&out.stdout).trim() == second => Some(1),
                Some(1) => Some(2),
                _ => None,
            };
        }
        if crate::platform::has_command("notify-send") {
            let child = tokio::process::Command::new("notify-send")
                .args([
                    "--app-name=Glass",
                    "--urgency=critical",
                    "--wait",
                    &format!("--action=0={first}"),
                    &format!("--action=1={second}"),
                    &format!("--action=2={last}"),
                    title,
                    body,
                ])
                .kill_on_drop(true)
                .output();
            let out = tokio::time::timeout(timeout, child).await.ok()?.ok()?;
            return String::from_utf8_lossy(&out.stdout).trim().parse().ok().filter(|i: &usize| *i < 3);
        }
        let _ = (title, body, secs);
        None
    }
    #[cfg(windows)]
    {
        use crate::platform::ps_string;
        // Yes/No/Cancel, a question icon, on top (MB_SYSTEMMODAL); -1 on timeout.
        let script = format!(
            "(New-Object -ComObject WScript.Shell).Popup({}, {secs}, {}, 3 + 32 + 4096)",
            ps_string(&format!("{body}\n\nYes: {first}\nNo: {second}\nCancel: {last}")),
            ps_string(title),
        );
        let out = tokio::process::Command::from(crate::platform::powershell(&script)).output().await.ok()?;
        match String::from_utf8_lossy(&out.stdout).trim() {
            "6" => Some(0),
            "7" => Some(1),
            "2" => Some(2),
            _ => None,
        }
    }
}

/// Asks for a line of text (e.g. a chat reply); `None` if cancelled.
pub async fn ask_text(title: &str, prompt: &str) -> Option<String> {
    if crate::testmode::enabled() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "text returned of (display dialog {} with title {} default answer \"\" buttons {{\"Cancel\", \"Send\"}} default button \"Send\")",
            applescript_string(prompt),
            applescript_string(title)
        );
        let out = tokio::process::Command::new("osascript")
            .args(["-e", &script])
            .output()
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return (out.status.success() && !text.is_empty()).then_some(text);
    }
    #[cfg(target_os = "linux")]
    {
        for (cmd, args) in [
            ("zenity", vec!["--entry".to_string(), format!("--title={title}"), format!("--text={prompt}")]),
            ("kdialog", vec!["--title".to_string(), title.to_string(), "--inputbox".to_string(), prompt.to_string()]),
        ] {
            if crate::platform::has_command(cmd) {
                let out = tokio::process::Command::new(cmd).args(&args).output().await.ok()?;
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                return (out.status.success() && !text.is_empty()).then_some(text);
            }
        }
        None
    }
    #[cfg(windows)]
    {
        use crate::platform::ps_string;
        let script = format!(
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Add-Type -AssemblyName Microsoft.VisualBasic; \
             [Microsoft.VisualBasic.Interaction]::InputBox({}, {})",
            ps_string(prompt),
            ps_string(title)
        );
        let out = tokio::process::Command::from(crate::platform::powershell(&script))
            .output()
            .await
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !text.is_empty()).then_some(text)
    }
}

/// An AppleScript string literal.
pub fn applescript_string(s: &str) -> String {
    let escaped: String = s
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    #[test]
    fn applescript_strings_are_escaped() {
        assert_eq!(super::applescript_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(super::applescript_string("x\u{7}y"), "\"xy\"");
    }
}
