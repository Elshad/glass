//! Claude Code, headless: the person's own `claude`, with its own sign-in, speaking
//! stream-json on stdin and stdout (what the Claude Agent SDK speaks to it).
//!
//! In: `{"type":"user",…}` messages and `control_request`s (`initialize`, `interrupt`).
//! Out: `system`, `assistant`, `user` (tool results), `stream_event` (deltas, with
//! `--include-partial-messages`), `result` at the end of a turn, and `control_request`s it
//! needs answered: `can_use_tool` (with `--permission-prompt-tool stdio`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::{Model, Provider};

/// How long the sign-in check may take (its first start can be slow).
const PROBE_TIMEOUT: Duration = Duration::from_secs(25);
/// Longest string kept from a tool's input or result.
const MAX_TEXT: usize = 4000;

/// For tests: a stand-in for `claude`.
const PATH_ENV: &str = "GLASS_CLAUDE_PATH";

/// Where Claude Code's installers put it, for when the login shell doesn't say.
fn candidates() -> Vec<PathBuf> {
    let home = crate::home();
    let mut v = vec![
        home.join(".local/bin/claude"),
        home.join(".claude/local/claude"),
        home.join(".npm-global/bin/claude"),
        home.join(".bun/bin/claude"),
        "/opt/homebrew/bin/claude".into(),
        "/usr/local/bin/claude".into(),
        "/usr/bin/claude".into(),
    ];
    if cfg!(windows) {
        v = vec![home.join(".local/bin/claude.exe"), home.join("AppData/Roaming/npm/claude.cmd")];
    }
    v
}

/// The login shell's PATH and where `claude` is on it. The service starts with a bare
/// PATH; the person's terminal has theirs, and Claude's tools should see the same.
pub(super) struct LoginEnv {
    pub path: Option<String>,
    pub claude: Option<PathBuf>,
}

pub(super) fn login_env() -> &'static LoginEnv {
    static ENV: OnceLock<LoginEnv> = OnceLock::new();
    ENV.get_or_init(|| {
        let (mut path, mut claude) = (None, None);
        #[cfg(unix)]
        {
            // Markers around what we want: profiles may print things of their own.
            let script = r#"printf '\n<glass-path>%s</glass-path>\n' "$PATH"; printf '<glass-claude>%s</glass-claude>\n' "$(command -v claude)""#;
            let out = std::process::Command::new(crate::terminal::shell_path())
                .args(["-l", "-c", script])
                .current_dir(crate::home())
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            if let Ok(out) = out {
                let text = String::from_utf8_lossy(&out.stdout);
                let between = |a: &str, b: &str| {
                    let s = text.rfind(a)? + a.len();
                    let e = text[s..].find(b)? + s;
                    Some(text[s..e].trim().to_owned()).filter(|v| !v.is_empty())
                };
                path = between("<glass-path>", "</glass-path>");
                claude = between("<glass-claude>", "</glass-claude>").map(PathBuf::from).filter(|p| p.is_absolute() && p.exists());
            }
        }
        LoginEnv { path, claude }
    })
}

/// The `claude` to run, if it's installed.
pub(super) fn executable() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(PATH_ENV) {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    login_env().claude.clone().or_else(|| candidates().into_iter().find(|p| p.is_file()))
}

/// A `claude` with the person's environment, in `cwd`, ready to talk stream-json.
pub(super) fn command(exe: &Path, cwd: &Path, args: &[String]) -> Command {
    let mut c = Command::new(exe);
    c.args(["--output-format", "stream-json", "--verbose", "--input-format", "stream-json"])
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // An IDE it finds would get its diffs; this one is driven from the viewer.
        .env("CLAUDE_CODE_AUTO_CONNECT_IDE", "0")
        .env("CLAUDE_CODE_IDE_SKIP_AUTO_INSTALL", "1")
        .env_remove("CLAUDECODE");
    if let Some(path) = &login_env().path {
        c.env("PATH", path);
    }
    #[cfg(unix)]
    c.process_group(0);
    c
}

/// The arguments for a chat: asks come to us (`stdio`), text streams as it's written.
/// `--allow-dangerously-skip-permissions` only lets a chat be switched to full access later
/// (Claude Code refuses that otherwise); it starts in `mode`.
/// `glass`: this program, given to Claude as its `glass` MCP server (`glass mcp`), so it can
/// see and use the computer whether or not you added Glass to Claude Code yourself. Under
/// that name it stands in for your own entry, so the tools aren't there twice.
pub(super) fn chat_args(model: Option<&str>, mode: &str, resume: Option<&str>, glass: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = [
        "--include-partial-messages",
        "--permission-prompt-tool",
        "stdio",
        "--allow-dangerously-skip-permissions",
        "--permission-mode",
        mode,
    ]
    .map(String::from)
    .into();
    if let Some(m) = model.filter(|m| !m.is_empty() && *m != "default") {
        a.extend(["--model".into(), m.into()]);
    }
    if let Some(r) = resume {
        a.extend(["--resume".into(), r.into()]);
    }
    if let Some(exe) = glass {
        let config = json!({"mcpServers": {GLASS_SERVER: {"type": "stdio", "command": exe, "args": ["mcp"]}}});
        a.extend(["--mcp-config".into(), config.to_string()]);
    }
    a
}

pub(super) const GLASS_SERVER: &str = "glass";

/// `auto`: Claude's own review approves routine steps and asks about risky ones.
pub(super) const MODES: &[&str] = &["default", "auto", "acceptEdits", "plan", "bypassPermissions"];

/// A change of permission mode in a running chat.
pub(super) fn set_mode(id: &str, mode: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "set_permission_mode", "mode": mode}}).to_string()
}

pub(super) fn set_model(id: &str, model: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "set_model", "model": model}}).to_string()
}

/// Asks for the subscription's limits; the answer's `request_id` starts with `glass-usage`.
pub(super) fn get_usage(id: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "get_usage"}}).to_string()
}

/// The windows a subscription is limited in, and their names for people.
const LIMITS: &[(&str, &str)] = &[("five_hour", "5-hour"), ("seven_day", "Weekly"), ("seven_day_opus", "Weekly Opus"), ("seven_day_sonnet", "Weekly Sonnet")];

/// How much of each limit is used, from a `get_usage` answer (none with an API key).
pub(super) fn limits(usage: &Value) -> Vec<super::Limit> {
    LIMITS
        .iter()
        .filter_map(|(key, name)| {
            let w = usage["rate_limits"].get(*key)?;
            Some(super::Limit {
                name,
                used: w.get("utilization_precise").or(w.get("utilization"))?.as_f64()?,
                resets: w.get("resets_at").and_then(Value::as_str).map(str::to_owned),
            })
        })
        .collect()
}

pub(super) fn initialize(id: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "initialize", "hooks": null}}).to_string()
}

pub(super) fn interrupt(id: &str) -> String {
    json!({"type": "control_request", "request_id": id, "request": {"subtype": "interrupt"}}).to_string()
}

pub(super) fn user_message(text: &str) -> String {
    json!({"type": "user", "message": {"role": "user", "content": text}, "parent_tool_use_id": null, "session_id": ""}).to_string()
}

/// The answer to a `can_use_tool` request. `answers` fills in an AskUserQuestion.
pub(super) fn permission(request: &str, input: &Value, allow: bool, answers: Option<Value>, note: Option<&str>) -> String {
    let response = if allow {
        let mut input = input.clone();
        if let (Some(answers), Some(obj)) = (answers, input.as_object_mut()) {
            obj.insert("answers".into(), answers);
        }
        json!({"behavior": "allow", "updatedInput": input})
    } else {
        let message = match note.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => format!("The user said no: {n}"),
            None => "The user said no to this. Don't do it; ask what they'd like instead.".into(),
        };
        json!({"behavior": "deny", "message": message})
    };
    json!({"type": "control_response", "response": {"subtype": "success", "request_id": request, "response": response}}).to_string()
}

/// A request we don't handle: an error, so it doesn't wait for good.
pub(super) fn unsupported(request: &str) -> String {
    json!({"type": "control_response", "response": {"subtype": "error", "request_id": request, "error": "Not supported in Glass"}})
        .to_string()
}

/// What one line from `claude` means for the chat.
#[derive(Debug, PartialEq)]
pub(super) enum Out {
    /// Shown, and kept for whoever opens the chat later.
    Event(Value),
    /// Shown as it streams, not kept (the whole text follows).
    Delta(String),
    /// A permission question; `input` is what to allow it with.
    Ask { request: String, event: Value, input: Value },
    /// It took back a question.
    Cancel(String),
    /// Its session, model and folder.
    Init { session: String, model: Option<String>, glass: Option<String> },
    /// The turn is over.
    Done(Value),
    /// It asked for something we don't do.
    Unsupported(String),
    /// Its answer to `get_usage`.
    Usage(Value),
    /// It turned down a change of permissions or model (`glass-set…`): the request and why.
    Refused(String, String),
}

fn clip(s: &str) -> String {
    if s.len() <= MAX_TEXT {
        return s.to_owned();
    }
    let mut end = MAX_TEXT;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// A tool's input with long strings cut short (a Write's whole file, say).
fn clip_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(clip(s)),
        Value::Array(a) => Value::Array(a.iter().map(clip_value).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), clip_value(v))).collect()),
        v => v.clone(),
    }
}

/// One line about a tool call: its command, file, pattern or address.
pub(super) fn summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str);
    let short = |p: &str| {
        let home = crate::home();
        match Path::new(p).strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => p.to_owned(),
        }
    };
    let line = match name {
        "Bash" => s("command").map(str::to_owned),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => s("file_path").or(s("notebook_path")).map(short),
        "Grep" | "Glob" => s("pattern").map(|p| match s("path") {
            Some(dir) => format!("{p} in {}", short(dir)),
            None => p.to_owned(),
        }),
        "WebFetch" => s("url").map(str::to_owned),
        "WebSearch" => s("query").map(str::to_owned),
        "Task" | "Agent" => s("description").map(str::to_owned),
        "TodoWrite" => Some("Update the plan".into()),
        _ => input.as_object().and_then(|o| o.values().find_map(Value::as_str)).map(str::to_owned),
    };
    let line = line.unwrap_or_default();
    let line = line.lines().next().unwrap_or("").to_owned();
    if line.chars().count() > 200 { format!("{}…", line.chars().take(200).collect::<String>()) } else { line }
}

/// The text of a tool result (a string, or blocks of text and images).
fn result_text(content: &Value) -> String {
    match content {
        Value::String(s) => clip(s),
        Value::Array(blocks) => clip(
            &blocks
                .iter()
                .filter_map(|b| match b.get("type").and_then(Value::as_str) {
                    Some("text") => b.get("text").and_then(Value::as_str).map(str::to_owned),
                    Some("image") => Some("[image]".into()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => String::new(),
    }
}

/// Reads one line of `claude`'s output.
pub(super) fn parse(line: &str) -> Vec<Out> {
    let Ok(m) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    // A subagent's own steps: its Task call and result are enough.
    let nested = m.get("parent_tool_use_id").is_some_and(|p| !p.is_null());
    match m.get("type").and_then(Value::as_str).unwrap_or("") {
        "system" => match m.get("subtype").and_then(Value::as_str) {
            Some("init") => vec![Out::Init {
                session: s(&m, "session_id").unwrap_or_default(),
                model: s(&m, "model"),
                glass: m["mcp_servers"]
                    .as_array()
                    .and_then(|ss| ss.iter().find(|x| x["name"] == GLASS_SERVER))
                    .map(|x| x["status"].as_str().unwrap_or("unknown").to_owned()),
            }],
            Some("compact_boundary") => vec![Out::Event(json!({"kind": "note", "text": "Earlier messages were summarized to make room."}))],
            _ => Vec::new(),
        },
        "stream_event" if !nested => {
            let e = &m["event"];
            if e["type"] == "content_block_delta" && e["delta"]["type"] == "text_delta" {
                s(&e["delta"], "text").map(Out::Delta).into_iter().collect()
            } else {
                Vec::new()
            }
        }
        "assistant" if !nested => m["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| match b.get("type").and_then(Value::as_str)? {
                "text" => {
                    let text = s(b, "text")?;
                    (!text.trim().is_empty()).then(|| Out::Event(json!({"kind": "text", "text": text})))
                }
                "tool_use" => {
                    let name = s(b, "name")?;
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    Some(Out::Event(json!({
                        "kind": "tool",
                        "tool": s(b, "id"),
                        "name": name,
                        "summary": summary(&name, &input),
                        "input": clip_value(&input),
                    })))
                }
                _ => None,
            })
            .collect(),
        "user" if !nested => m["message"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .map(|b| {
                Out::Event(json!({
                    "kind": "toolResult",
                    "tool": s(b, "tool_use_id"),
                    "error": b["is_error"].as_bool().unwrap_or(false),
                    "text": result_text(&b["content"]),
                }))
            })
            .collect(),
        "result" => {
            let error = m["is_error"].as_bool().unwrap_or(false);
            vec![Out::Done(json!({
                "kind": "result",
                "ok": !error,
                "error": if error { s(&m, "result").or_else(|| s(&m, "subtype")) } else { None },
                "ms": m.get("duration_ms"),
            }))]
        }
        "control_request" => {
            let id = s(&m, "request_id").unwrap_or_default();
            let r = &m["request"];
            if r["subtype"] != "can_use_tool" {
                return vec![Out::Unsupported(id)];
            }
            let name = s(r, "tool_name").unwrap_or_default();
            let input = r.get("input").cloned().unwrap_or(json!({}));
            let event = json!({
                "kind": "ask",
                "request": id,
                "name": name,
                "title": s(r, "description").or_else(|| s(r, "display_name")),
                "summary": summary(&name, &input),
                "input": clip_value(&input),
            });
            vec![Out::Ask { request: id, event, input }]
        }
        "control_response" => {
            let r = &m["response"];
            match r["request_id"].as_str() {
                Some(id) if id.starts_with("glass-usage") && r["subtype"] == "success" => vec![Out::Usage(r["response"].clone())],
                Some(id) if id.starts_with("glass-set") && r["subtype"] == "error" => {
                    vec![Out::Refused(id.into(), r["error"].as_str().unwrap_or("Claude Code said no.").into())]
                }
                _ => Vec::new(),
            }
        }
        "control_cancel_request" => s(&m, "request_id").map(Out::Cancel).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Is `claude` installed, and whose subscription would it use? Starts it just long enough
/// to answer `initialize` (no model call, no hooks).
pub(super) async fn probe() -> Provider {
    let mut p = Provider {
        id: "claude",
        name: "Claude Code",
        installed: false,
        version: None,
        signed_in: false,
        account: None,
        plan: None,
        error: None,
        models: Vec::new(),
        limits: Vec::new(),
    };
    let Some(exe) = executable() else {
        p.error = Some("Claude Code isn't installed on this computer.".into());
        return p;
    };
    p.installed = true;
    let args = ["--settings".to_owned(), r#"{"disableAllHooks":true}"#.to_owned(), "--strict-mcp-config".to_owned()];
    let mut cmd = command(&exe, &crate::home(), &args);
    cmd.stderr(Stdio::null()).env("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            p.error = Some(format!("Couldn't start {}: {e}", exe.display()));
            return p;
        }
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return p;
    };
    let answer = async {
        stdin.write_all(format!("{}\n{}\n", initialize("glass-probe"), get_usage("glass-usage-probe")).as_bytes()).await.ok()?;
        let mut lines = BufReader::new(stdout).lines();
        let (mut init, mut usage) = (None, None);
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
            if m["type"] != "control_response" {
                continue;
            }
            match m["response"]["request_id"].as_str() {
                Some("glass-probe") => init = Some(m["response"].clone()),
                Some("glass-usage-probe") => usage = Some(m["response"].clone()),
                _ => {}
            }
            // Usage is a nicety: initialize failing or done with it is enough.
            if init.as_ref().is_some_and(|i| i["subtype"] != "success") || (init.is_some() && usage.is_some()) {
                break;
            }
        }
        init.map(|i| (i, usage))
    };
    let answer = tokio::time::timeout(PROBE_TIMEOUT, answer).await;
    let _ = child.start_kill();
    let _ = child.wait().await;
    match answer {
        Err(_) => p.error = Some("Claude Code took too long to answer.".into()),
        Ok(None) => p.error = Some("Claude Code stopped before saying who it's signed in as.".into()),
        Ok(Some((r, _))) if r["subtype"] != "success" => {
            p.error = Some(r["error"].as_str().unwrap_or("Claude Code couldn't start.").to_owned())
        }
        Ok(Some((r, usage))) => {
            read_initialize(&mut p, &r["response"]);
            if let Some(u) = usage.filter(|u| u["subtype"] == "success") {
                p.limits = limits(&u["response"]);
            }
        }
    }
    p
}

/// Fills in the account, version and models from an `initialize` answer.
pub(super) fn read_initialize(p: &mut Provider, r: &Value) {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    p.version = s(r, "claude_code_version");
    let account = &r["account"];
    let first_party = s(account, "apiProvider").is_none_or(|a| a == "firstParty");
    p.account = s(account, "email");
    p.plan = s(account, "subscriptionType").or_else(|| (!first_party).then(|| s(account, "apiProvider")).flatten());
    p.signed_in = !first_party || p.account.is_some() || p.plan.is_some() || s(account, "apiKeySource").is_some();
    if !p.signed_in {
        p.error = Some("Claude Code isn't signed in here. Run `claude auth login` in the Terminal.".into());
    }
    p.models = r["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(Model {
                value: s(m, "value")?,
                name: s(m, "displayName").or_else(|| s(m, "value"))?,
                description: s(m, "description"),
            })
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_turn() {
        let init = r#"{"type":"system","subtype":"init","session_id":"s1","model":"claude-opus-5-5","cwd":"/x","mcp_servers":[{"name":"other","status":"connected"},{"name":"glass","status":"failed"}]}"#;
        assert_eq!(parse(init), vec![Out::Init { session: "s1".into(), model: Some("claude-opus-5-5".into()), glass: Some("failed".into()) }]);
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi"}},"parent_tool_use_id":null}"#;
        assert_eq!(parse(delta), vec![Out::Delta("Hi".into())]);
        let tool = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Sure."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls -la\nmore"}}]},"parent_tool_use_id":null}"#;
        let out = parse(tool);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], Out::Event(json!({"kind": "text", "text": "Sure."})));
        let Out::Event(e) = &out[1] else { panic!() };
        assert_eq!(e["summary"], "ls -la");
        assert_eq!(e["tool"], "t1");
        let result = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"a\nb"}],"is_error":false}]},"parent_tool_use_id":null}"#;
        assert_eq!(parse(result), vec![Out::Event(json!({"kind": "toolResult", "tool": "t1", "error": false, "text": "a\nb"}))]);
        let done = r#"{"type":"result","subtype":"success","is_error":false,"total_cost_usd":0.01,"duration_ms":1200}"#;
        assert!(matches!(&parse(done)[0], Out::Done(v) if v["ok"] == true && v["ms"] == 1200));
    }

    #[test]
    fn a_subagents_steps_stay_inside_it() {
        let nested = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"inner"}]},"parent_tool_use_id":"t9"}"#;
        assert!(parse(nested).is_empty());
    }

    #[test]
    fn asks_and_answers() {
        let ask = r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","description":"Write a file","input":{"command":"echo hi > a.txt"}}}"#;
        let [Out::Ask { request, event, input }] = &parse(ask)[..] else { panic!() };
        assert_eq!(request, "r1");
        assert_eq!(event["title"], "Write a file");
        let yes: Value = serde_json::from_str(&permission(request, input, true, None, None)).unwrap();
        assert_eq!(yes["response"]["response"]["behavior"], "allow");
        assert_eq!(yes["response"]["response"]["updatedInput"]["command"], "echo hi > a.txt");
        assert_eq!(yes["response"]["request_id"], "r1");
        let no: Value = serde_json::from_str(&permission(request, input, false, None, Some("use b.txt"))).unwrap();
        assert_eq!(no["response"]["response"]["behavior"], "deny");
        assert!(no["response"]["response"]["message"].as_str().unwrap().contains("use b.txt"));
        let q: Value = serde_json::from_str(&permission("r2", &json!({"questions": []}), true, Some(json!({"Which?": "A"})), None)).unwrap();
        assert_eq!(q["response"]["response"]["updatedInput"]["answers"]["Which?"], "A");
        let other = r#"{"type":"control_request","request_id":"r3","request":{"subtype":"elicitation"}}"#;
        assert_eq!(parse(other), vec![Out::Unsupported("r3".into())]);
    }

    #[test]
    fn signed_in_or_not() {
        let mut p = Provider::default();
        read_initialize(&mut p, &json!({"claude_code_version": "2.1.0", "account": {"email": "a@b.c", "subscriptionType": "Max", "apiProvider": "firstParty"}, "models": [{"value": "default", "displayName": "Default"}]}));
        assert!(p.signed_in);
        assert_eq!(p.plan.as_deref(), Some("Max"));
        assert_eq!(p.models.len(), 1);
        let mut p = Provider::default();
        read_initialize(&mut p, &json!({"account": {"apiProvider": "firstParty"}}));
        assert!(!p.signed_in);
        assert!(p.error.is_some());
        let mut p = Provider::default();
        read_initialize(&mut p, &json!({"account": {"apiProvider": "bedrock"}}));
        assert!(p.signed_in, "a cloud provider's own credentials");
    }

    #[test]
    fn reads_limits() {
        let usage = json!({"rate_limits": {"five_hour": null, "seven_day": {"utilization": 51, "utilization_precise": 51.5, "resets_at": "2026-12-09T12:59:59Z"}}});
        let l = limits(&usage);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].name, l[0].used), ("Weekly", 51.5));
        assert!(limits(&json!({"rate_limits_available": false})).is_empty());
        let answer = r#"{"type":"control_response","response":{"subtype":"success","request_id":"glass-usage-3","response":{"rate_limits":{}}}}"#;
        assert!(matches!(&parse(answer)[..], [Out::Usage(_)]));
        let no = r#"{"type":"control_response","response":{"subtype":"error","request_id":"glass-set-1","error":"Nope"}}"#;
        assert_eq!(parse(no), vec![Out::Refused("glass-set-1".into(), "Nope".into())]);
        let other = r#"{"type":"control_response","response":{"subtype":"success","request_id":"glass-init-1","response":{}}}"#;
        assert!(parse(other).is_empty());
    }

    #[test]
    fn long_inputs_are_cut() {
        let big = "x".repeat(MAX_TEXT * 2);
        let v = clip_value(&json!({"content": big}));
        assert!(v["content"].as_str().unwrap().len() <= MAX_TEXT + 3);
        assert_eq!(summary("Write", &json!({"file_path": "/etc/hosts"})), "/etc/hosts");
    }
}
