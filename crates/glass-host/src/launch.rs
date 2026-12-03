//! `open`: an app by name or bundle id, or a web page, in one step instead of Spotlight's
//! four. Agents under a grant get only what their grant allows: the app is resolved first
//! and refused if it's protected or outside their apps, and of addresses only web pages
//! (any other kind of link can open any app). macOS for now.

use serde_json::{Value, json};

use crate::computer::Refused;

pub async fn open(app: Option<String>, url: Option<String>) -> Result<Value, Refused> {
    crate::computer::may_act(false).await?;
    let agent = match crate::grants::current() {
        crate::grants::Actor::Agent(g) => Some(g),
        crate::grants::Actor::Owner => None,
    };
    let (what, args) = match (app.as_deref().map(str::trim).filter(|a| !a.is_empty()), url.as_deref().map(str::trim).filter(|u| !u.is_empty())) {
        (Some(_), Some(_)) => return Err(Refused("give app or url, not both".into())),
        (None, None) => return Err(Refused("say which app or url to open".into())),
        (Some(app), None) => {
            let bundle = resolve(app).await;
            if let Some(g) = &agent {
                let bundle = bundle.as_deref().ok_or_else(|| Refused(format!("no app called {app:?} on this computer")))?;
                allowed(g, bundle)?;
            }
            match bundle {
                Some(b) => (app.to_string(), vec!["-b".to_string(), b]),
                None => (app.to_string(), vec!["-a".to_string(), app.to_string()]),
            }
        }
        (None, Some(url)) => {
            let lower = url.to_lowercase();
            let web = lower.starts_with("https://") || lower.starts_with("http://");
            if agent.is_some() && !web {
                return Err(Refused("Agents open only web pages (http or https): other links can start any app.".into()));
            }
            if let Some(g) = &agent
                && let Some(browser) = default_browser().await
            {
                allowed(g, &browser)?;
            }
            (url.to_string(), vec![url.to_string()])
        }
    };
    run(args).await?;
    crate::computer::announce("open", what.clone(), None);
    Ok(json!({ "text": format!("Opened {what}.") }))
}

/// Protected apps never; an agent limited to some apps, only those.
fn allowed(g: &crate::grants::Grant, bundle: &str) -> Result<(), Refused> {
    if crate::grants::PROTECTED_APPS.contains(&bundle) {
        return Err(Refused(format!("{bundle} is protected: agents can't use it. Ask the person with request_help.")));
    }
    if let Some(apps) = &g.apps
        && !apps.iter().any(|a| a == bundle)
    {
        return Err(Refused(format!("This agent may only use {}; {bundle} isn't one of them.", apps.join(", "))));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
async fn run(args: Vec<String>) -> Result<(), Refused> {
    let out = tokio::process::Command::new("/usr/bin/open").args(&args).output().await.map_err(|e| Refused(e.to_string()))?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(Refused(if why.is_empty() { "it couldn't be opened".into() } else { why }))
    }
}

#[cfg(not(target_os = "macos"))]
async fn run(_: Vec<String>) -> Result<(), Refused> {
    Err(Refused("open works on macOS only for now: use press_keys and type_text (the Start menu, or the launcher).".into()))
}

/// An app's bundle id, from its bundle id or its name (as in /Applications).
#[cfg(target_os = "macos")]
async fn resolve(app: &str) -> Option<String> {
    let app = app.trim_end_matches(".app").to_string();
    tokio::task::spawn_blocking(move || {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::NSString;
        let ws = NSWorkspace::sharedWorkspace();
        // A bundle id names itself.
        if app.contains('.') && !app.contains(' ') && ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(&app)).is_some() {
            return Some(app);
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let dirs = ["/Applications".to_string(), "/Applications/Utilities".into(), "/System/Applications".into(), "/System/Applications/Utilities".into(), format!("{home}/Applications")];
        let wanted = format!("{}.app", app.to_lowercase());
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().to_lowercase() == wanted {
                    return bundle_id(&e.path());
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

#[cfg(target_os = "macos")]
fn bundle_id(app: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/defaults").arg("read").arg(app.join("Contents/Info")).arg("CFBundleIdentifier").output().ok()?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !id.is_empty()).then_some(id)
}

/// The app web pages open in.
#[cfg(target_os = "macos")]
async fn default_browser() -> Option<String> {
    tokio::task::spawn_blocking(|| {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        let url = NSURL::URLWithString(&NSString::from_str("https://example.com"))?;
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
        bundle_id(std::path::Path::new(&app.path()?.to_string()))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(not(target_os = "macos"))]
async fn resolve(_: &str) -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
async fn default_browser() -> Option<String> {
    None
}
