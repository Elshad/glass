//! Agents reading apps as text instead of pixels (`snapshot`), and acting on what they
//! read (`press`, `set_value`) through Accessibility, without moving the person's pointer
//! or typing. Each element an agent can act on gets a ref like `@k3f9:e12`, good only for
//! that snapshot: acting on one first checks the element is still there and still the
//! same, and refuses rather than act on whatever took its place. macOS (Accessibility)
//! and Windows (UI Automation).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::computer::Refused;

/// An app to read.
pub struct Found {
    pub pid: i32,
    pub bundle: String,
    pub name: String,
}

/// One element of an app's window.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub struct Node {
    /// Short and lowercase: "button", "textfield", "text".
    pub role: String,
    pub name: Option<String>,
    pub value: Option<String>,
    /// A password field: its value is never read.
    pub secret: bool,
    pub enabled: bool,
    pub focused: bool,
    pub editable: bool,
    /// What's under it wasn't read (too deep, too many, too slow).
    pub cut: bool,
    /// Its place in `Walk::handles`, when it can be acted on.
    pub handle: Option<usize>,
    /// Where it is: x, y, width, height in global points.
    pub frame: Option<[f64; 4]>,
    pub children: Vec<Node>,
}

/// A walk of an app: its windows (and open menus), and the elements that can be acted on.
pub struct Walk {
    pub roots: Vec<Node>,
    pub handles: Vec<ax::Element>,
    pub partial: bool,
}

/// Limits on one walk.
pub struct Budget {
    pub depth: usize,
    pub nodes: usize,
    pub until: Instant,
}

/// What a kept element is now.
pub struct Now {
    pub role: String,
    pub name: Option<String>,
    pub enabled: bool,
    /// Where it is: x, y, width, height in global points.
    pub frame: Option<[f64; 4]>,
}

/// Where the keyboard is: the app and window in front and the element with the focus.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub struct Focus {
    pub pid: i32,
    pub bundle: String,
    pub app: String,
    pub window: Option<String>,
    /// Short and lowercase, as in snapshots; none when nothing in the app has the focus.
    pub role: Option<String>,
    pub name: Option<String>,
    /// A text field's text (never a password field's).
    pub value: Option<String>,
    /// It (or what it's in) takes typing.
    pub editable: bool,
}

/// What became of an action, as far as the app says.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub enum Outcome {
    Done,
    /// Sent, but the app didn't reply in time: it may or may not have happened.
    Unconfirmed,
    /// The element can't do that through Accessibility: nothing happened.
    Unsupported,
    /// The element is gone: nothing happened.
    Gone,
    Failed(String),
}

#[cfg(target_os = "macos")]
use crate::platform::ax;
#[cfg(windows)]
use crate::platform::uia as ax;

#[cfg(not(any(target_os = "macos", windows)))]
mod ax {
    use super::{Budget, Found, Now, Outcome, Walk};

    const NOT_HERE: &str = "Reading apps as text works on macOS and Windows only for now; use screenshot.";

    pub struct Element;

    pub fn find_app(_: Option<&str>) -> Result<Found, String> {
        Err(NOT_HERE.into())
    }
    pub fn walk(_: &Found, _: bool, _: Budget) -> Result<Walk, String> {
        Err(NOT_HERE.into())
    }
    pub fn look(_: &Element) -> Option<Now> {
        None
    }
    pub fn press(_: &Element) -> Outcome {
        Outcome::Failed(NOT_HERE.into())
    }
    pub fn set_value(_: &Element, _: &str) -> Outcome {
        Outcome::Failed(NOT_HERE.into())
    }
    pub fn value(_: &Element) -> Option<String> {
        None
    }
    pub fn focus() -> Option<super::Focus> {
        None
    }
}

/// What the OS calls the interface apps describe themselves through.
const VIA: &str = if cfg!(windows) { "UI Automation" } else { "Accessibility" };

/// Lines a snapshot shows unless the agent asks for more, and at most.
const LINES: usize = 400;
const MOST_LINES: usize = 2000;

/// A walk stops after this many elements, this deep (not counting empty wrappers), or
/// after this long, and says what it skipped.
const MOST_NODES: usize = 6000;
const MOST_DEPTH: usize = 40;
const WALK_TIME: Duration = Duration::from_secs(4);

/// Snapshots kept for each agent (refs from older ones are refused), and in all.
const KEPT_EACH: usize = 3;
const KEPT_ALL: usize = 16;

/// An element a snapshot gave a ref, and what it was then.
struct Kept {
    handle: ax::Element,
    role: String,
    name: Option<String>,
    secret: bool,
    editable: bool,
}

struct Snapshot {
    id: String,
    asker: String,
    pid: i32,
    app: String,
    kept: Vec<Arc<Kept>>,
}

static SNAPSHOTS: Mutex<Vec<Snapshot>> = Mutex::new(Vec::new());

fn new_id() -> String {
    const DIGITS: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut b = [0u8; 4];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("random");
    b.iter().map(|x| DIGITS[*x as usize % DIGITS.len()] as char).collect()
}

fn keep(snapshot: Snapshot) {
    let mut all = SNAPSHOTS.lock().unwrap();
    let asker = snapshot.asker.clone();
    all.push(snapshot);
    while all.iter().filter(|s| s.asker == asker).count() > KEPT_EACH {
        let oldest = all.iter().position(|s| s.asker == asker).unwrap();
        all.remove(oldest);
    }
    while all.len() > KEPT_ALL {
        all.remove(0);
    }
}

/// `@k3f9:e12` (or without the @) as the snapshot id and element number.
fn parse_ref(r: &str) -> Option<(&str, usize)> {
    let (snap, el) = r.trim().trim_start_matches('@').split_once(':')?;
    let n = el.strip_prefix('e')?.parse().ok()?;
    (!snap.is_empty() && n > 0).then_some((snap, n))
}

/// The element a ref names, if it's from one of this agent's recent snapshots.
fn resolve(r: &str) -> Result<(i32, String, Arc<Kept>), Refused> {
    let Some((snap, n)) = parse_ref(r) else {
        return Err(Refused(format!("{r:?} isn't a ref: use one from snapshot, like @k3f9:e12.")));
    };
    let asker = crate::computer::asker();
    let all = SNAPSHOTS.lock().unwrap();
    let s = all
        .iter()
        .find(|s| s.id == snap && s.asker == asker)
        .ok_or_else(|| Refused(format!("Snapshot {snap} is gone (only your last {KEPT_EACH} are kept). Take a new snapshot. Nothing was done.")))?;
    let kept = s.kept.get(n - 1).cloned().ok_or_else(|| Refused(format!("Snapshot {snap} has no element e{n}. Nothing was done.")))?;
    Ok((s.pid, s.app.clone(), kept))
}

/// Text that fits on a line.
fn clip(s: &str, most: usize) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > most { format!("{}…", s.chars().take(most).collect::<String>()) } else { s }
}

fn label(role: &str, name: Option<&str>) -> String {
    match name {
        Some(n) => format!("{role} {:?}", clip(n, 60)),
        None => format!("the {role}"),
    }
}

/// Which nodes to show, at what depth, in order. A node shows if it can be acted on, is
/// text, is a window or menu, or was cut short; an unnamed one that doesn't is left out
/// (its children take its place), and a named one shows only if something under it does.
///
/// Text that only repeats what the line above it says (a link's or heading's own words,
/// in pieces or whole) is left out: `above` is that link's or heading's name.
fn lines<'a>(n: &'a Node, depth: usize, root: bool, above: Option<&'a str>, out: &mut Vec<(usize, &'a Node)>) {
    let repeats = n.role == "text" && n.children.is_empty() && matches!((&n.name, above), (Some(t), Some(a)) if a.contains(t.trim()));
    let text = matches!(n.role.as_str(), "text" | "heading") && n.name.is_some() && !repeats;
    let show = root || n.handle.is_some() || text || n.cut;
    let start = out.len();
    if show {
        out.push((depth, n));
    }
    // Only what can be acted on or is a heading speaks for the text under it.
    let above = match show {
        true if n.handle.is_some() || n.role == "heading" => n.name.as_deref(),
        true => None,
        false => above,
    };
    for c in &n.children {
        lines(c, if show { depth + 1 } else { depth }, false, above, out);
    }
    if !show && n.name.is_some() && out.len() > start {
        out.insert(start, (depth, n));
        for l in &mut out[start + 1..] {
            l.0 += 1;
        }
    }
}

fn line(depth: usize, n: &Node, r: Option<&str>) -> String {
    let mut s = format!("{}{}", "  ".repeat(depth), n.role);
    if let Some(name) = &n.name {
        s += &format!(" {:?}", clip(name, 100));
    }
    if n.secret {
        s += " (password, hidden)";
    } else if let Some(v) = &n.value {
        match (n.role.as_str(), v.as_str()) {
            ("checkbox" | "radio" | "switch" | "tab", "1") => s += " checked",
            ("checkbox" | "radio" | "switch" | "tab", "0") => {}
            ("checkbox", "2") => s += " mixed",
            _ => s += &format!(" = {:?}", clip(v, 80)),
        }
    }
    if !n.enabled {
        s += " disabled";
    }
    if n.focused {
        s += " focused";
    }
    if n.cut {
        s += " …";
    }
    if let Some(r) = r {
        s += &format!(" {r}");
    }
    s
}

/// A walk as text, the nodes that got refs (e1 first), and how many lines didn't fit.
/// With `find`, only lines whose name or value has it (any case), under the lines they're in.
/// `at` says where to click a line's element, in the agent's screenshot pixels.
fn render<'a>(id: &str, roots: &'a [Node], most: usize, find: Option<&str>, at: &dyn Fn(&Node) -> Option<String>) -> (String, Vec<&'a Node>, usize) {
    let mut all = Vec::new();
    for r in roots {
        lines(r, 0, true, None, &mut all);
    }
    if let Some(q) = find.map(str::to_lowercase).filter(|q| !q.trim().is_empty()) {
        let hit = |n: &Node| [&n.name, &n.value].into_iter().flatten().any(|t| t.to_lowercase().contains(q.trim()));
        let mut keep = vec![false; all.len()];
        for i in (0..all.len()).filter(|&i| hit(all[i].1)) {
            keep[i] = true;
            // The lines it's in: each nearest line above at a shallower depth.
            let mut depth = all[i].0;
            for j in (0..i).rev() {
                if depth == 0 {
                    break;
                }
                if all[j].0 < depth {
                    keep[j] = true;
                    depth = all[j].0;
                }
            }
        }
        all = all.into_iter().zip(keep).filter_map(|(l, k)| k.then_some(l)).collect();
    }
    let mut out = String::new();
    let mut refs = Vec::new();
    for (depth, n) in all.iter().take(most) {
        let r = n.handle.map(|_| {
            refs.push(*n);
            match at(n) {
                Some(at) => format!("@{id}:e{} {at}", refs.len()),
                None => format!("@{id}:e{}", refs.len()),
            }
        });
        out += &line(*depth, n, r.as_deref());
        out.push('\n');
    }
    (out, refs, all.len().saturating_sub(most))
}

async fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, Refused> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Refused(e.to_string()))
}

/// An agent under a grant doesn't read protected apps, or apps outside its limit.
fn readable(app: &Found) -> Result<(), Refused> {
    let crate::grants::Actor::Agent(g) = crate::grants::current() else { return Ok(()) };
    if crate::grants::PROTECTED_APPS.contains(&app.bundle.as_str()) {
        return Err(Refused(format!("{} is protected: agents don't read it. Ask the person with request_help.", app.name)));
    }
    if let Some(apps) = &g.apps
        && !apps.contains(&app.bundle)
    {
        return Err(Refused(format!("This agent only sees {}.", apps.join(", "))));
    }
    Ok(())
}

/// Where the keyboard is now, in a line: `Safari, window "Inbox"; focus: textfield
/// "To" = "ann@" (takes typing)`. What an agent under a grant may not read shows as just
/// the app. `None` where that can't be told (Linux).
pub async fn now() -> Option<String> {
    let f = blocking(ax::focus).await.ok()??;
    let mut s = if f.app.is_empty() { "?".to_string() } else { f.app.clone() };
    if readable(&Found { pid: f.pid, bundle: f.bundle.clone(), name: f.app.clone() }).is_err() {
        return Some(s);
    }
    if let Some(w) = &f.window {
        s += &format!(", window {:?}", clip(w, 80));
    }
    match &f.role {
        Some(role) => {
            s += &format!("; focus: {role}");
            if let Some(n) = &f.name {
                s += &format!(" {:?}", clip(n, 60));
            }
            if let Some(v) = &f.value {
                s += &format!(" = {:?}", clip(v, 80));
            }
            if f.editable {
                s += " (takes typing)";
            }
        }
        None => s += "; nothing has the keyboard focus",
    }
    Some(s)
}

pub async fn snapshot(app: Option<String>, all_windows: bool, most: Option<usize>, find: Option<String>) -> Result<Value, Refused> {
    crate::computer::may_act(true).await?;
    let found = blocking(move || ax::find_app(app.as_deref())).await?.map_err(Refused)?;
    readable(&found)?;
    let (found, walk) = blocking(move || {
        let budget = Budget { depth: MOST_DEPTH, nodes: MOST_NODES, until: Instant::now() + WALK_TIME };
        let walk = ax::walk(&found, all_windows, budget);
        (found, walk)
    })
    .await?;
    let walk = walk.map_err(Refused)?;
    let id = new_id();
    // Where each element is in the agent's screenshots: one display's pixels, or `d<id>`
    // after them when there are several. None when it's scrolled off or hidden.
    let locate = crate::computer::locator().await;
    let several = crate::computer::display_count().await > 1;
    let at = |n: &Node| {
        let (x, y) = center(n.frame)?;
        let (d, px, py) = locate(x, y)?;
        Some(if several { format!("at {px:.0},{py:.0} d{d}") } else { format!("at {px:.0},{py:.0}") })
    };
    let (tree, refs, more) = render(&id, &walk.roots, most.unwrap_or(LINES).clamp(20, MOST_LINES), find.as_deref(), &at);

    // Keep what got a ref; let the rest go.
    let mut handles: Vec<Option<ax::Element>> = walk.handles.into_iter().map(Some).collect();
    let mut kept = Vec::new();
    for n in &refs {
        let Some(handle) = n.handle.and_then(|h| handles.get_mut(h)?.take()) else { continue };
        kept.push(Arc::new(Kept { handle, role: n.role.clone(), name: n.name.clone(), secret: n.secret, editable: n.editable }));
    }
    let count = kept.len();
    keep(Snapshot { id: id.clone(), asker: crate::computer::asker(), pid: found.pid, app: found.name.clone(), kept });

    let mut head = format!(
        "{} ({}), snapshot {id}: {count} elements to act on with press or set_value, by ref; \"at x,y\" is where it is in screenshot pixels, for click.",
        found.name, found.bundle
    );
    if walk.partial {
        head += " Parts marked … weren't read (too large or slow): use screenshot for those.";
    }
    if let Some(q) = find.as_deref().filter(|q| !q.trim().is_empty()) {
        head += &if tree.is_empty() {
            format!(" Nothing in it says {q:?}: try other words, or a snapshot without find.")
        } else {
            format!(" Only what says {q:?}, under what it's in.")
        };
    }
    if more > 0 {
        head += &format!(" {more} more lines not shown (pass max_lines for more).");
    }
    crate::computer::announce("snapshot", format!("of {}", found.name), None);
    // Where each ref is (global points), for numbering them on a screenshot.
    let marks: Vec<Value> = refs.iter().enumerate().filter_map(|(i, n)| n.frame.map(|f| json!([i + 1, f[0], f[1], f[2], f[3]]))).collect();
    Ok(json!({ "text": format!("{head}\n\n{tree}"), "snapshot": id, "refs": count, "marks": marks, "bundle": found.bundle }))
}

/// The element a ref names, checked to be still there and still the same: what it says
/// now (for labels), and where it is.
async fn current(r: &str) -> Result<(i32, Arc<Kept>, String, Option<[f64; 4]>), Refused> {
    let (pid, app, kept) = resolve(r)?;
    let k = kept.clone();
    let now = blocking(move || ax::look(&k.handle)).await?;
    let gone = || Refused(format!("{} in {app} is gone (the window changed). Take a new snapshot. Nothing was done.", label(&kept.role, kept.name.as_deref())));
    let Now { role, name, enabled, frame } = now.ok_or_else(gone)?;
    // A field's name can come from its placeholder, which goes once there's text.
    if role != kept.role || (!kept.editable && name != kept.name) {
        return Err(Refused(format!(
            "{r} was {} but is now {}: the window changed. Take a new snapshot. Nothing was done.",
            label(&kept.role, kept.name.as_deref()),
            label(&role, name.as_deref())
        )));
    }
    let what = label(&kept.role, kept.name.as_deref());
    if !enabled {
        return Err(Refused(format!("{what} is disabled right now. Nothing was done.")));
    }
    crate::grants::check_input(crate::grants::Target::App(pid)).map_err(Refused)?;
    Ok((pid, kept, what, frame))
}

fn center(frame: Option<[f64; 4]>) -> Option<(f64, f64)> {
    frame.map(|[x, y, w, h]| (x + w / 2.0, y + h / 2.0))
}

/// Clicks the middle of an element of app `pid`, if that's on a display and that app is
/// what's there (not a window over it). `None` when it isn't: nothing was done.
async fn click_on(pid: i32, frame: Option<[f64; 4]>, what: &str) -> Result<Option<String>, Refused> {
    let Some((x, y)) = center(frame) else { return Ok(None) };
    let Some((display, px, py, ..)) = crate::computer::locate(x, y).await else { return Ok(None) };
    let (at, owner) = blocking(move || {
        (crate::grants::target_app(crate::grants::Target::Point(x, y)), crate::grants::target_app(crate::grants::Target::App(pid)))
    })
    .await?;
    if at.is_none() || at != owner {
        return Ok(None);
    }
    crate::computer::click(Some(display), px, py, None, 1).await?;
    Ok(Some(format!("{what} has no press through {VIA}, so it was clicked (at {px:.0}, {py:.0} on display {display}).")))
}

/// Where to click instead, in the agent's screenshot pixels.
async fn click_instead(frame: Option<[f64; 4]>) -> String {
    match center(frame) {
        Some((x, y)) => match crate::computer::locate(x, y).await {
            Some((d, px, py, ..)) => format!(" Click it instead, at {px:.0}, {py:.0} on display {d}."),
            None => " Click it instead (take a screenshot to find it).".into(),
        },
        None => " Click it instead (take a screenshot to find it).".into(),
    }
}

async fn show_at(kind: &str, detail: String, frame: Option<[f64; 4]>) {
    let at = match center(frame) {
        Some((x, y)) => crate::computer::locate(x, y).await.map(|(d, _, _, nx, ny)| (d, nx, ny)),
        None => None,
    };
    crate::computer::announce(kind, detail, at);
}

pub async fn press(r: &str) -> Result<Value, Refused> {
    crate::computer::may_act(false).await?;
    let (pid, kept, what, frame) = current(r).await?;
    let k = kept.clone();
    let outcome = blocking(move || ax::press(&k.handle)).await?;
    let said = match outcome {
        Outcome::Done => format!("Pressed {what}."),
        Outcome::Unconfirmed => format!(
            "Pressed {what}, but the app didn't confirm it in time (it may be busy, or a dialog opened). Check with snapshot or screenshot before pressing again."
        ),
        Outcome::Unsupported => {
            // Many web page elements have no press: click it, when it's what's on top there.
            if let Some(said) = click_on(pid, frame, &what).await? {
                return Ok(json!({ "text": said }));
            }
            return Err(Refused(format!("{what} can't be pressed through {VIA}; nothing was done.{}", click_instead(frame).await)));
        }
        Outcome::Gone => return Err(Refused(format!("{what} is gone (the window changed). Take a new snapshot. Nothing was done."))),
        Outcome::Failed(why) => {
            return Err(Refused(format!("Pressing {what} failed ({why}); it may not have happened. Check before trying again.")));
        }
    };
    show_at("press", what, frame).await;
    Ok(json!({ "text": said }))
}

pub async fn set_value(r: &str, text: &str) -> Result<Value, Refused> {
    crate::computer::may_act(false).await?;
    if text.chars().count() > 10_000 {
        return Err(Refused("too much text at once (10,000 characters at most)".into()));
    }
    let (_, kept, what, frame) = current(r).await?;
    if !kept.editable {
        return Err(Refused(format!("{what} isn't a text field: use press, or click it and type_text. Nothing was done.")));
    }
    if kept.secret && matches!(crate::grants::current(), crate::grants::Actor::Agent(_)) {
        return Err(Refused(format!("{what} is a password field. Ask the person to fill it in with request_help.")));
    }
    let (k, t) = (kept.clone(), text.to_string());
    let (outcome, now) = blocking(move || {
        let outcome = ax::set_value(&k.handle, &t);
        let now = if k.secret { None } else { ax::value(&k.handle) };
        (outcome, now)
    })
    .await?;
    let said = match outcome {
        Outcome::Done | Outcome::Unconfirmed => match now {
            _ if kept.secret => format!("Filled in {what}."),
            Some(v) if v == text => format!("Set {what}."),
            Some(v) => format!("Set {what}, but it now shows {:?}: the app may have changed or refused it.", clip(&v, 80)),
            None => format!("Set {what}, but couldn't read it back to check."),
        },
        Outcome::Unsupported => {
            return Err(Refused(format!("{what} can't be filled in through {VIA}; nothing was done. Click it and use type_text.")));
        }
        Outcome::Gone => return Err(Refused(format!("{what} is gone (the window changed). Take a new snapshot. Nothing was done."))),
        Outcome::Failed(why) => return Err(Refused(format!("Filling in {what} failed ({why}). Check it before trying again."))),
    };
    // What was set isn't shown to viewers or logged: it may be a secret.
    show_at("fill", format!("{what} ({} characters)", text.chars().count()), frame).await;
    Ok(json!({ "text": said }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, name: Option<&str>, handle: Option<usize>, children: Vec<Node>) -> Node {
        Node {
            role: role.into(),
            name: name.map(Into::into),
            value: None,
            secret: false,
            enabled: true,
            focused: false,
            editable: false,
            cut: false,
            handle,
            frame: None,
            children,
        }
    }

    #[test]
    fn refs_parse_only_whole() {
        assert_eq!(parse_ref("@k3f9:e12"), Some(("k3f9", 12)));
        assert_eq!(parse_ref("k3f9:e1"), Some(("k3f9", 1)));
        assert_eq!(parse_ref("@e12"), None);
        assert_eq!(parse_ref("@k3f9:e0"), None);
        assert_eq!(parse_ref("@:e3"), None);
    }

    #[test]
    fn wrappers_fold_away_and_named_groups_stay_when_they_hold_something() {
        let tree = node("window", Some("Doc"), None, vec![
            node("group", None, None, vec![node("group", None, None, vec![node("button", Some("Save"), Some(0), vec![])])]),
            node("group", Some("Sidebar"), None, vec![node("link", Some("Home"), Some(1), vec![])]),
            node("group", Some("Empty"), None, vec![node("image", None, None, vec![])]),
            node("text", Some("Hello"), None, vec![]),
        ]);
        let roots = [tree];
        let (text, refs, more) = render("ab12", &roots, 100, None, &|_| None);
        assert_eq!(
            text,
            "window \"Doc\"\n  button \"Save\" @ab12:e1\n  group \"Sidebar\"\n    link \"Home\" @ab12:e2\n  text \"Hello\"\n"
        );
        assert_eq!((refs.iter().map(|n| n.handle).collect::<Vec<_>>(), more), (vec![Some(0), Some(1)], 0));
    }

    #[test]
    fn text_that_repeats_its_link_or_heading_is_left_out() {
        let tree = node("webarea", Some("Page"), None, vec![
            node("link", Some("Issues (1)"), Some(0), vec![
                node("text", Some("Issues"), None, vec![]),
                node("text", Some("("), None, vec![]),
                node("text", Some("1"), None, vec![]),
            ]),
            node("heading", Some("Menu"), None, vec![node("text", Some("Menu"), None, vec![])]),
            node("group", Some("Sidebar"), None, vec![node("text", Some("bar"), None, vec![])]),
            node("link", Some("More"), Some(1), vec![node("text", Some("Details"), None, vec![])]),
        ]);
        let roots = [tree];
        let (text, _, _) = render("ab12", &roots, 100, None, &|_| None);
        assert_eq!(
            text,
            "webarea \"Page\"\n  link \"Issues (1)\" @ab12:e1\n  heading \"Menu\"\n  group \"Sidebar\"\n    text \"bar\"\n  link \"More\" @ab12:e2\n    text \"Details\"\n"
        );
    }

    #[test]
    fn find_keeps_what_matches_and_what_its_in() {
        let tree = node("window", Some("Mail"), None, vec![
            node("group", Some("Toolbar"), None, vec![
                node("button", Some("Send"), Some(0), vec![]),
                node("button", Some("Attach"), Some(1), vec![]),
            ]),
            node("group", Some("Sidebar"), None, vec![node("link", Some("Inbox"), Some(2), vec![])]),
            node("button", Some("Resend later"), Some(3), vec![]),
        ]);
        let roots = [tree];
        let (text, refs, _) = render("ab12", &roots, 100, Some("SEND"), &|_| None);
        assert_eq!(text, "window \"Mail\"\n  group \"Toolbar\"\n    button \"Send\" @ab12:e1\n  button \"Resend later\" @ab12:e2\n");
        assert_eq!(refs.iter().map(|n| n.handle).collect::<Vec<_>>(), vec![Some(0), Some(3)]);
    }

    #[test]
    fn a_long_tree_stops_at_the_limit_and_says_so() {
        let kids = (0..10).map(|i| node("button", Some(&format!("B{i}")), Some(i), vec![])).collect();
        let roots = [node("window", None, None, kids)];
        let (text, refs, more) = render("ab12", &roots, 4, None, &|_| None);
        assert_eq!(text.lines().count(), 4);
        assert_eq!(refs.len(), 3);
        assert_eq!(more, 7);
    }

    #[test]
    fn passwords_never_show_and_states_read_plainly() {
        let mut pw = node("passwordfield", Some("Password"), Some(0), vec![]);
        pw.secret = true;
        pw.value = Some("hunter2".into());
        assert_eq!(line(0, &pw, Some("@x:e1")), "passwordfield \"Password\" (password, hidden) @x:e1");
        let mut cb = node("checkbox", Some("Remember me"), Some(1), vec![]);
        cb.value = Some("1".into());
        cb.enabled = false;
        assert_eq!(line(1, &cb, None), "  checkbox \"Remember me\" checked disabled");
    }

    #[test]
    fn only_the_last_few_snapshots_of_each_agent_are_kept() {
        for i in 0..5 {
            keep(Snapshot { id: format!("t{i}"), asker: "test-keeper".into(), pid: 1, app: "X".into(), kept: Vec::new() });
        }
        let ids: Vec<String> = SNAPSHOTS.lock().unwrap().iter().filter(|s| s.asker == "test-keeper").map(|s| s.id.clone()).collect();
        assert_eq!(ids, ["t2", "t3", "t4"]);
    }
}

