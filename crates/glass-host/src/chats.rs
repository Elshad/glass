//! Chats with coding agents on this computer, from the viewer (owner only): the person's
//! own Claude Code, signed in with their own account, run headless here. A chat belongs to
//! the computer, not to the viewer that started it: it goes on working when that viewer
//! leaves, and every owner's viewer sees it, its questions and its answers.

mod claude;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc};

use crate::control::ServerMsg;

/// What's kept of a chat for a viewer that opens it later.
const MAX_EVENTS: usize = 1500;
/// Agents running at once.
const MAX_RUNNING: usize = 6;
/// Chats kept (finished ones go first).
const MAX_CHATS: usize = 30;
/// How long a sign-in check is good for.
const PROVIDERS_FRESH: Duration = Duration::from_secs(300);
/// Turns at least this long notify when they end.
const NOTIFY_AFTER: Duration = Duration::from_secs(30);
/// What's kept of an agent's stderr, for when it stops unexpectedly.
const STDERR_TAIL: usize = 2000;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ClientChat {
    /// Which agents are installed and signed in (`refresh`: check again now).
    Providers {
        #[serde(default)]
        refresh: bool,
    },
    /// The chats there are.
    List,
    /// A new chat in `cwd` (relative to the home folder, or absolute), starting with `text`.
    Start {
        provider: String,
        #[serde(default)]
        cwd: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        text: String,
        /// Comes back on `started`, so the viewer that asked can open it.
        #[serde(default)]
        req: Option<u32>,
    },
    Send { id: u64, text: String },
    /// Stop what it's doing (the chat stays).
    Interrupt { id: u64 },
    /// The answer to an `ask`. `answers`: an AskUserQuestion's, question to label.
    Answer {
        id: u64,
        request: String,
        allow: bool,
        #[serde(default)]
        answers: Option<Value>,
        #[serde(default)]
        note: Option<String>,
    },
    /// Everything kept of a chat.
    History { id: u64 },
    /// End the agent and forget the chat.
    Close { id: u64 },
    /// Change a chat's permission mode or model, even while it works.
    Configure {
        id: u64,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        model: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ServerChat {
    Providers { providers: Vec<Provider> },
    List { chats: Vec<Summary> },
    Started { id: u64, req: Option<u32> },
    /// Something new in a chat. `event.n` numbers the kept ones; deltas have none.
    Event { id: u64, event: Value },
    History { id: u64, events: Vec<Value> },
    /// Too much went by for this viewer to keep up: ask for what it has open again.
    Resync,
    /// How much of the subscription's limits is used, after a turn.
    Limits { limits: Vec<Limit> },
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    pub version: Option<String>,
    pub signed_in: bool,
    /// The account's email.
    pub account: Option<String>,
    /// Its subscription, e.g. "Claude Max".
    pub plan: Option<String>,
    /// What's wrong, said for the person.
    pub error: Option<String>,
    pub models: Vec<Model>,
    /// How much of each subscription limit is used.
    pub limits: Vec<Limit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Limit {
    pub name: &'static str,
    /// Percent.
    pub used: f64,
    pub resets: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Model {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: u64,
    pub provider: &'static str,
    pub title: String,
    pub cwd: String,
    pub model: Option<String>,
    pub mode: String,
    /// `working`, `asking` (waiting for an answer), `idle` or `ended`.
    pub state: &'static str,
    /// Unix milliseconds.
    pub updated: u64,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A running agent: lines to write to it, and the process (ended when dropped).
struct Proc {
    stdin: mpsc::UnboundedSender<String>,
    /// Which run this is, so the end of an old one doesn't touch a new one.
    run: u64,
    _child: Arc<tokio::sync::Mutex<tokio::process::Child>>,
}

struct Chat {
    id: u64,
    title: String,
    cwd: PathBuf,
    model: Option<String>,
    mode: String,
    events: Vec<Value>,
    next_n: u64,
    /// Its session, to pick it up again (`--resume`) once the process has ended.
    session: Option<String>,
    proc: Option<Proc>,
    working: bool,
    /// Open permission questions: request id to the tool input to allow it with.
    asks: HashMap<String, Value>,
    /// Settings asked for but not yet confirmed: the request, and what to go back to.
    undo: HashMap<String, (Option<String>, Option<Option<String>>)>,
    updated: u64,
    /// When the turn under way started.
    turn: Option<Instant>,
}

impl Chat {
    fn summary(&self) -> Summary {
        Summary {
            id: self.id,
            provider: "claude",
            title: self.title.clone(),
            cwd: short_path(&self.cwd),
            model: self.model.clone(),
            mode: self.mode.clone(),
            state: if !self.asks.is_empty() {
                "asking"
            } else if self.working {
                "working"
            } else if self.proc.is_some() {
                "idle"
            } else {
                "ended"
            },
            updated: self.updated,
        }
    }
}

fn short_path(p: &std::path::Path) -> String {
    match p.strip_prefix(crate::home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

struct Manager {
    chats: Mutex<BTreeMap<u64, Chat>>,
    tx: broadcast::Sender<ServerChat>,
    next_id: AtomicU64,
    next_run: AtomicU64,
    providers: tokio::sync::Mutex<Option<(Instant, Vec<Provider>)>>,
}

static CHATS: LazyLock<Manager> = LazyLock::new(|| Manager {
    chats: Mutex::new(BTreeMap::new()),
    tx: broadcast::channel(2048).0,
    next_id: AtomicU64::new(1),
    next_run: AtomicU64::new(1),
    providers: tokio::sync::Mutex::new(None),
});

/// Everything that happens in chats, for an owner's viewer (`ServerMsg::Chats`), until
/// `out` closes. Starts with the list.
pub fn follow(out: mpsc::UnboundedSender<ServerMsg>) {
    let mut rx = CHATS.tx.subscribe();
    let _ = out.send(ServerMsg::Chats(list()));
    tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                _ = out.closed() => return,
                msg = rx.recv() => msg,
            };
            let msg = match msg {
                Ok(m) => m,
                Err(broadcast::error::RecvError::Lagged(_)) => ServerChat::Resync,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            if out.send(ServerMsg::Chats(msg)).is_err() {
                return;
            }
        }
    });
}

fn broadcast(msg: ServerChat) {
    let _ = CHATS.tx.send(msg);
}

fn list() -> ServerChat {
    let chats = CHATS.chats.lock().unwrap();
    let mut v: Vec<_> = chats.values().map(Chat::summary).collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.updated));
    ServerChat::List { chats: v }
}

/// Keeps `event` (numbered) and sends it to everyone.
fn emit(chat: &mut Chat, mut event: Value) {
    event["n"] = json!(chat.next_n);
    chat.next_n += 1;
    chat.updated = now_ms();
    chat.events.push(event.clone());
    if chat.events.len() > MAX_EVENTS {
        let extra = chat.events.len() - MAX_EVENTS;
        chat.events.drain(..extra);
    }
    broadcast(ServerChat::Event { id: chat.id, event });
}

/// Handles one message from an owner's viewer; answers that are just for it go to `out`.
pub async fn handle(msg: ClientChat, out: &mpsc::UnboundedSender<ServerMsg>) -> Result<()> {
    let reply = |m: ServerChat| {
        let _ = out.send(ServerMsg::Chats(m));
    };
    match msg {
        ClientChat::Providers { refresh } => reply(ServerChat::Providers { providers: providers(refresh).await }),
        ClientChat::List => reply(list()),
        ClientChat::Start { provider, cwd, model, mode, text, req } => {
            if provider != "claude" {
                bail!("Glass doesn't know the agent \"{provider}\".");
            }
            let id = start(&cwd, model, mode, &text)?;
            reply(ServerChat::Started { id, req });
            broadcast(list());
        }
        ClientChat::Send { id, text } => {
            send(id, &text)?;
            broadcast(list());
        }
        ClientChat::Interrupt { id } => {
            let chats = CHATS.chats.lock().unwrap();
            let chat = chats.get(&id).context("That chat is gone.")?;
            if let Some(p) = &chat.proc {
                let _ = p.stdin.send(claude::interrupt(&format!("glass-interrupt-{}", now_ms())));
            }
        }
        ClientChat::Answer { id, request, allow, answers, note } => {
            let mut chats = CHATS.chats.lock().unwrap();
            let chat = chats.get_mut(&id).context("That chat is gone.")?;
            // Answered already, here or on another device.
            let Some(input) = chat.asks.remove(&request) else { return Ok(()) };
            if let Some(p) = &chat.proc {
                let _ = p.stdin.send(claude::permission(&request, &input, allow, answers.clone(), note.as_deref()));
            }
            emit(chat, json!({"kind": "answered", "request": request, "allow": allow, "answers": answers}));
            drop(chats);
            broadcast(list());
        }
        ClientChat::History { id } => {
            let chats = CHATS.chats.lock().unwrap();
            let chat = chats.get(&id).context("That chat is gone.")?;
            reply(ServerChat::History { id, events: chat.events.clone() });
        }
        ClientChat::Configure { id, mode, model } => {
            let mut chats = CHATS.chats.lock().unwrap();
            let chat = chats.get_mut(&id).context("That chat is gone.")?;
            let tag = format!("glass-set-{}", now_ms());
            if let Some(mode) = mode.filter(|m| claude::MODES.contains(&m.as_str()) && *m != chat.mode) {
                if let Some(p) = &chat.proc {
                    let _ = p.stdin.send(claude::set_mode(&tag, &mode));
                    chat.undo.insert(tag.clone(), (Some(chat.mode.clone()), None));
                }
                chat.mode = mode.clone();
                emit(chat, json!({"kind": "config", "mode": mode}));
                // Full access means no more permission asks, including the ones already waiting
                // (its questions to you still wait).
                if mode == "bypassPermissions" {
                    let waiting: Vec<_> = chat.asks.iter().filter(|(_, i)| i.get("questions").is_none()).map(|(r, _)| r.clone()).collect();
                    for request in waiting {
                        let Some(input) = chat.asks.remove(&request) else { continue };
                        if let Some(p) = &chat.proc {
                            let _ = p.stdin.send(claude::permission(&request, &input, true, None, None));
                        }
                        emit(chat, json!({"kind": "answered", "request": request, "allow": true}));
                    }
                }
            }
            if let Some(model) = model.filter(|m| !m.is_empty() && Some(m) != chat.model.as_ref()) {
                if let Some(p) = &chat.proc {
                    let _ = p.stdin.send(claude::set_model(&format!("{tag}-model"), &model));
                    chat.undo.insert(format!("{tag}-model"), (None, Some(chat.model.clone())));
                }
                chat.model = Some(model.clone()).filter(|m| m != "default");
                emit(chat, json!({"kind": "config", "model": model}));
            }
            drop(chats);
            broadcast(list());
        }
        ClientChat::Close { id } => {
            // Dropping it ends its process.
            CHATS.chats.lock().unwrap().remove(&id);
            broadcast(list());
        }
    }
    Ok(())
}

async fn providers(refresh: bool) -> Vec<Provider> {
    // One check at a time; the others wait for its answer.
    let mut cache = CHATS.providers.lock().await;
    if !refresh
        && let Some((at, p)) = &*cache
        && at.elapsed() < PROVIDERS_FRESH
    {
        return p.clone();
    }
    let p = vec![claude::probe().await];
    *cache = Some((Instant::now(), p.clone()));
    p
}

fn resolve_cwd(cwd: &str) -> Result<PathBuf> {
    let cwd = cwd.trim();
    let home = crate::home();
    let path = match cwd {
        "" | "~" => home,
        c if c.starts_with("~/") => home.join(&c[2..]),
        c if std::path::Path::new(c).is_absolute() => PathBuf::from(c),
        c => home.join(c),
    };
    if !path.is_dir() {
        bail!("There's no folder {} on this computer.", short_path(&path));
    }
    Ok(path)
}

fn start(cwd: &str, model: Option<String>, mode: Option<String>, text: &str) -> Result<u64> {
    let cwd = resolve_cwd(cwd)?;
    let mode = mode.filter(|m| claude::MODES.contains(&m.as_str())).unwrap_or_else(|| "default".into());
    let text = text.trim();
    if text.is_empty() {
        bail!("Say what you'd like it to do.");
    }
    let id = CHATS.next_id.fetch_add(1, Ordering::Relaxed);
    let mut title: String = text.lines().next().unwrap_or("").chars().take(80).collect();
    if title.len() < text.len() {
        title.push('…');
    }
    let chat = Chat {
        id,
        title,
        cwd,
        model: model.filter(|m| !m.is_empty() && m != "default"),
        mode,
        events: Vec::new(),
        next_n: 1,
        session: None,
        proc: None,
        working: false,
        asks: HashMap::new(),
        undo: HashMap::new(),
        updated: now_ms(),
        turn: None,
    };
    {
        let mut chats = CHATS.chats.lock().unwrap();
        // Room for it: the chats that ended longest ago go.
        while chats.len() >= MAX_CHATS {
            let oldest = chats.values().filter(|c| c.proc.is_none()).min_by_key(|c| c.updated).map(|c| c.id);
            match oldest {
                Some(old) => chats.remove(&old),
                None => bail!("There are too many chats open. Close one first."),
            };
        }
        chats.insert(id, chat);
    }
    if let Err(e) = send(id, text) {
        CHATS.chats.lock().unwrap().remove(&id);
        return Err(e);
    }
    Ok(id)
}

/// Says `text` in chat `id`, starting (or resuming) its agent if it isn't running.
fn send(id: u64, text: &str) -> Result<()> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let mut chats = CHATS.chats.lock().unwrap();
    let running = chats.values().filter(|c| c.proc.is_some()).count();
    let chat = chats.get_mut(&id).context("That chat is gone.")?;
    if chat.proc.is_none() {
        if running >= MAX_RUNNING {
            bail!("{MAX_RUNNING} agents are already running here. Close a chat first.");
        }
        chat.proc = Some(spawn(chat)?);
    }
    let proc = chat.proc.as_ref().unwrap();
    proc.stdin.send(claude::user_message(text)).ok().context("The agent stopped.")?;
    if !chat.working {
        chat.turn = Some(Instant::now());
    }
    chat.working = true;
    emit(chat, json!({"kind": "user", "text": text}));
    Ok(())
}

const GLASS_OFF: &str = "Glass’s tools didn’t start, so Claude can’t see or use this computer’s screen in this chat.";

fn spawn(chat: &mut Chat) -> Result<Proc> {
    let exe = claude::executable().context("Claude Code isn't installed on this computer.")?;
    let glass = std::env::current_exe().ok();
    let args = claude::chat_args(chat.model.as_deref(), &chat.mode, chat.session.as_deref(), glass.as_deref());
    let mut child = claude::command(&exe, &chat.cwd, &args).spawn().with_context(|| format!("Couldn't start {}", exe.display()))?;
    let run = CHATS.next_run.fetch_add(1, Ordering::Relaxed);
    tracing::info!("chats: chat {} started claude in {} (run {run})", chat.id, chat.cwd.display());
    let mut stdin = child.stdin.take().context("no stdin")?;
    let stdout = child.stdout.take().context("no stdout")?;
    let mut stderr = child.stderr.take().context("no stderr")?;
    let child = Arc::new(tokio::sync::Mutex::new(child));
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    // Asks for its account and models first, as the Agent SDK does.
    let _ = tx.send(claude::initialize(&format!("glass-init-{run}")));
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let tail = Arc::new(Mutex::new(String::new()));
    {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut t = tail.lock().unwrap();
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > STDERR_TAIL {
                    let mut cut = t.len() - STDERR_TAIL;
                    while !t.is_char_boundary(cut) {
                        cut += 1;
                    }
                    t.drain(..cut);
                }
            }
        });
    }
    let id = chat.id;
    let waiter = child.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            on_line(id, run, &line);
        }
        let code = waiter.lock().await.wait().await.ok().and_then(|s| s.code());
        // Let stderr finish arriving.
        tokio::time::sleep(Duration::from_millis(100)).await;
        on_exit(id, run, code, &tail.lock().unwrap());
    });
    Ok(Proc { stdin: tx, run, _child: child })
}

fn on_line(id: u64, run: u64, line: &str) {
    let outs = claude::parse(line);
    if outs.is_empty() {
        return;
    }
    let mut chats = CHATS.chats.lock().unwrap();
    let Some(chat) = chats.get_mut(&id).filter(|c| c.proc.as_ref().is_some_and(|p| p.run == run)) else {
        return;
    };
    let mut changed = false;
    for out in outs {
        match out {
            claude::Out::Event(e) => emit(chat, e),
            claude::Out::Delta(text) => broadcast(ServerChat::Event { id, event: json!({"kind": "delta", "text": text}) }),
            claude::Out::Ask { request, event, input } => {
                chat.asks.insert(request, input);
                emit(chat, event);
                changed = true;
                crate::push::activity("Claude is asking", &chat.title, &format!("chat-ask-{id}"));
            }
            claude::Out::Cancel(request) => {
                if chat.asks.remove(&request).is_some() {
                    emit(chat, json!({"kind": "answered", "request": request, "cancelled": true}));
                    changed = true;
                }
            }
            claude::Out::Init { session, model, glass } => {
                let first = chat.session.is_none();
                chat.session = Some(session).filter(|s| !s.is_empty());
                // Whether Claude got Glass's tools to see and use the screen.
                let tools = match glass.as_deref() {
                    Some("connected" | "pending") => "on",
                    _ => "off",
                };
                if first {
                    emit(chat, json!({"kind": "init", "model": model, "cwd": short_path(&chat.cwd), "mode": chat.mode, "glass": tools}));
                } else if tools == "off" {
                    emit(chat, json!({"kind": "error", "text": GLASS_OFF}));
                }
                if chat.model.is_none() {
                    chat.model = model;
                    changed = true;
                }
            }
            claude::Out::Done(e) => {
                chat.working = false;
                // A question it was waiting on no longer is.
                chat.asks.clear();
                chat.undo.clear();
                // A long turn's end is worth a notification (a short one, you saw).
                if chat.turn.take().is_some_and(|t| t.elapsed() >= NOTIFY_AFTER) {
                    let title = if e["ok"] == true { "Claude finished" } else { "Claude stopped" };
                    crate::push::activity(title, &chat.title, &format!("chat-done-{id}"));
                }
                if let Some(p) = &chat.proc {
                    let _ = p.stdin.send(claude::get_usage(&format!("glass-usage-{}", now_ms())));
                }
                emit(chat, e);
                changed = true;
            }
            claude::Out::Usage(u) => {
                let limits = claude::limits(&u);
                if !limits.is_empty() {
                    let cache = CHATS.providers.try_lock().ok();
                    if let Some(mut cache) = cache
                        && let Some((_, ps)) = cache.as_mut()
                    {
                        for p in ps.iter_mut().filter(|p| p.id == "claude") {
                            p.limits = limits.clone();
                        }
                    }
                    broadcast(ServerChat::Limits { limits });
                }
            }
            claude::Out::Refused(request, why) => {
                let (mode, model) = chat.undo.remove(&request).unwrap_or_default();
                if let Some(mode) = mode {
                    chat.mode = mode;
                    emit(chat, json!({"kind": "config", "mode": chat.mode}));
                }
                if let Some(model) = model {
                    emit(chat, json!({"kind": "config", "model": model.clone().unwrap_or_else(|| "default".into())}));
                    chat.model = model;
                }
                emit(chat, json!({"kind": "error", "text": format!("Couldn’t change it: {why}")}));
                changed = true;
            }
            claude::Out::Unsupported(request) => {
                if let Some(p) = &chat.proc {
                    let _ = p.stdin.send(claude::unsupported(&request));
                }
            }
        }
    }
    drop(chats);
    if changed {
        broadcast(list());
    }
}

fn on_exit(id: u64, run: u64, code: Option<i32>, stderr: &str) {
    let mut chats = CHATS.chats.lock().unwrap();
    let Some(chat) = chats.get_mut(&id).filter(|c| c.proc.as_ref().is_some_and(|p| p.run == run)) else {
        return;
    };
    tracing::info!("chats: chat {id}'s claude exited ({code:?})");
    chat.proc = None;
    chat.asks.clear();
    let was_working = std::mem::replace(&mut chat.working, false);
    let detail = stderr.trim();
    if was_working || code.is_some_and(|c| c != 0) {
        let text = if detail.is_empty() {
            format!("Claude Code stopped{}.", code.map(|c| format!(" (exit code {c})")).unwrap_or_default())
        } else {
            format!("Claude Code stopped: {detail}")
        };
        emit(chat, json!({"kind": "error", "text": text}));
    }
    drop(chats);
    broadcast(list());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_parse() {
        let m: ClientChat = serde_json::from_str(r#"{"op":"start","provider":"claude","cwd":"~/code","text":"hi","req":3}"#).unwrap();
        assert!(matches!(m, ClientChat::Start { req: Some(3), .. }));
        let m: ClientChat = serde_json::from_str(r#"{"op":"answer","id":1,"request":"r","allow":true}"#).unwrap();
        assert!(matches!(m, ClientChat::Answer { allow: true, .. }));
        let s = serde_json::to_string(&ServerMsg::Chats(ServerChat::Started { id: 2, req: None })).unwrap();
        assert_eq!(s, r#"{"t":"chats","op":"started","id":2,"req":null}"#);
    }

    #[test]
    fn folders_resolve_from_home() {
        assert_eq!(resolve_cwd("").unwrap(), crate::home());
        assert_eq!(resolve_cwd("~").unwrap(), crate::home());
        assert!(resolve_cwd("~/surely-not-a-folder-glass").is_err());
        assert_eq!(short_path(&crate::home()), "~");
    }
}
