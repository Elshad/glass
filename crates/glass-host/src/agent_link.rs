//! Agent links from the agent's side: `glass mcp` reaching a computer from any network,
//! given a link its owner made with `glass link --agent` (glassdesk.dev/app/#r=<key>&a=<code>).
//!
//! It connects the way a browser does (crate::remote): glassdesk.dev introduces the two
//! sides, the computer signs its answer, and the connection is end-to-end encrypted. It
//! opens only "mcp" data channels, each one HTTP request to that computer's agents-only
//! server, where the link's code is traded once for a grant. The grant's refresh token is
//! kept (linked.json, private), so the computer stays reachable until its owner revokes it.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use bytes::BytesMut;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use webrtc::data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceGatheringState, RTCIceServer, RTCPeerConnectionIceEvent,
    RTCPeerConnectionState, RTCSessionDescription, Registry, register_default_interceptors,
};

use crate::remote::{AGENT_CHANNEL, b64url, b64url_decode};

const STUN: &str = "stun:stun.cloudflare.com:3478";
/// Largest data channel message sent.
const CHUNK: usize = 16 * 1024;
/// A tool call can wait on the person (a question, a pause) for a long time.
const CALL_WAIT: Duration = Duration::from_secs(35 * 60);
/// Access tokens last 10 minutes (crate::grants::ACCESS_SECS); renewed a little before.
const ACCESS_FOR: Duration = Duration::from_secs(9 * 60);
/// How many times to ask for a computer that isn't online yet, a second apart.
const OFFLINE_TRIES: u32 = 15;

/// What a link says.
#[derive(Debug, PartialEq)]
pub struct Parsed {
    /// Where its introducer is, e.g. https://glassdesk.dev.
    pub base: String,
    /// The computer's public key (base64url).
    pub key: String,
    /// The one-time code, in an agent link.
    pub code: Option<String>,
}

pub fn parse(link: &str) -> Result<Parsed> {
    let link = link.trim();
    let (base, fragment) = link
        .split_once("/app/#")
        .context("that isn't a Glass link (it should look like https://glassdesk.dev/app/#r=…)")?;
    ensure!(
        base.starts_with("https://") || base.starts_with("http://"),
        "that isn't a Glass link"
    );
    let (mut key, mut code) = (None, None);
    for pair in fragment.split('&') {
        match pair.split_once('=') {
            Some(("r", v)) => key = Some(v.to_string()),
            Some(("a", v)) => code = Some(v.to_string()),
            _ => {}
        }
    }
    let key = key
        .filter(|k| b64url_decode(k).is_some_and(|b| b.len() == 65))
        .context("that link has no computer in it")?;
    Ok(Parsed {
        base: base.to_string(),
        key,
        code,
    })
}

/// A computer reached through a link, as remembered.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub base: String,
    pub key: String,
    pub client_id: String,
    pub refresh: String,
}

fn store_path() -> std::path::PathBuf {
    crate::remote::dir().join("linked.json")
}

pub fn load() -> Vec<Saved> {
    std::fs::read(store_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Saves `m`, replacing any entry for the same computer.
fn save(m: &Saved) -> Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _one = LOCK.lock().unwrap();
    let mut all = load();
    all.retain(|s| s.key != m.key);
    all.push(m.clone());
    crate::remote::write_private(&store_path(), &serde_json::to_vec_pretty(&all)?)
}

/// The runtime links run on (`glass mcp` is otherwise synchronous).
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        // wss:// to the introducer needs a TLS backend chosen (`glass mcp` sets none up).
        let _ = rustls::crypto::ring::default_provider().install_default();
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime for agent links")
    })
}

// ---- The peer connection ----

struct Handler {
    gathered: tokio::sync::mpsc::Sender<()>,
    found: tokio::sync::watch::Sender<(bool, bool)>,
    state: tokio::sync::watch::Sender<RTCPeerConnectionState>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gathered.try_send(());
        }
    }
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        use webrtc::peer_connection::RTCIceCandidateType as Kind;
        match event.candidate.typ {
            Kind::Srflx => self.found.send_modify(|f| f.0 = true),
            Kind::Relay => self.found.send_modify(|f| f.1 = true),
            _ => {}
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.state.send(state);
    }
}

#[derive(Deserialize)]
struct IceServer {
    urls: Value,
    #[serde(default)]
    username: String,
    #[serde(default)]
    credential: String,
}

struct Peer {
    pc: Arc<dyn PeerConnection>,
    /// Open channels between requests (HTTP keep-alive): the first came with the offer.
    /// They're kept, not closed: closing one while another opens can hand the new one the
    /// old one's stream id, and the close with it.
    idle: Mutex<Vec<Arc<dyn DataChannel>>>,
    state: tokio::sync::watch::Receiver<RTCPeerConnectionState>,
}

impl Peer {
    fn alive(&self) -> bool {
        !matches!(
            *self.state.borrow(),
            RTCPeerConnectionState::Failed
                | RTCPeerConnectionState::Closed
                | RTCPeerConnectionState::Disconnected
        )
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let pc = self.pc.clone();
        runtime().spawn(async move {
            let _ = pc.close().await;
        });
    }
}

async fn next_json<S>(ws: &mut S, wait: Duration) -> Result<Value>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .context("the computer didn't answer")?
            .context("glassdesk.dev closed the connection")??;
        if let Message::Text(t) = msg {
            return Ok(serde_json::from_str(t.as_str())?);
        }
    }
}

/// Connects to the computer with this key, as a browser would, and proves it's that one.
async fn open(base: &str, key: &str) -> Result<Peer> {
    let public = b64url_decode(key).context("bad key")?;
    let url = format!(
        "{}/signal/connect/{}",
        base.trim_end_matches('/').replacen("http", "ws", 1),
        crate::remote::id_for(&public)
    );
    // A computer that just turned remote access on (glass link --agent does) takes a moment
    // to reach glassdesk.dev: ask again for a little while.
    let mut tries = 0;
    let (mut ws, hello) = loop {
        let (mut ws, _) = tokio_tungstenite::connect_async(url.as_str())
            .await
            .context("couldn't reach glassdesk.dev")?;
        let hello = next_json(&mut ws, Duration::from_secs(10)).await?;
        ensure!(hello["t"] == "hello", "unexpected reply from glassdesk.dev");
        if hello["online"] == true {
            break (ws, hello);
        }
        let _ = ws.close(None).await;
        tries += 1;
        ensure!(
            tries < OFFLINE_TRIES,
            "that computer is offline, or remote access is turned off on it"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let turn: Vec<IceServer> =
        serde_json::from_value(hello["iceServers"].clone()).unwrap_or_default();
    let want_relay = !turn.is_empty();
    let mut servers = vec![RTCIceServer {
        urls: vec![STUN.into()],
        ..Default::default()
    }];
    servers.extend(turn.into_iter().map(|s| {
        RTCIceServer {
            urls: match s.urls {
                Value::String(u) => vec![u],
                Value::Array(a) => a
                    .into_iter()
                    .filter_map(|u| u.as_str().map(String::from))
                    .collect(),
                _ => Vec::new(),
            },
            username: s.username,
            credential: s.credential,
        }
    }));
    let mut media = MediaEngine::default();
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let (gathered_tx, mut gathered) = tokio::sync::mpsc::channel(1);
    let (found_tx, mut found) = tokio::sync::watch::channel((false, false));
    let (state_tx, state) = tokio::sync::watch::channel(RTCPeerConnectionState::New);
    let handler = Arc::new(Handler {
        gathered: gathered_tx,
        found: found_tx,
        state: state_tx,
    });
    let pc = PeerConnectionBuilder::new()
        .with_configuration(
            RTCConfigurationBuilder::new()
                .with_ice_servers(servers)
                .build(),
        )
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_handler(handler)
        .with_runtime(webrtc::runtime::default_runtime().context("no async runtime")?)
        .with_udp_addrs(vec!["0.0.0.0:0".to_string(), "[::]:0".to_string()])
        .build()
        .await?;
    let pc: Arc<dyn PeerConnection> = Arc::new(pc);
    // The first channel says what this is: an agent (crate::remote).
    let first = pc
        .create_data_channel(
            AGENT_CHANNEL,
            Some(RTCDataChannelInit {
                ordered: true,
                ..Default::default()
            }),
        )
        .await?;
    let offer = pc.create_offer(None).await?;
    pc.set_local_description(offer).await?;
    // Non-trickle, as the browser does: one message each way.
    let enough = async {
        let _ = found
            .wait_for(|&(srflx, relay)| srflx && (relay || !want_relay))
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    tokio::select! {
        _ = gathered.recv() => {}
        _ = enough => {}
        _ = tokio::time::sleep(Duration::from_millis(if want_relay { 2500 } else { 1500 })) => {}
    }
    let offer_sdp = pc
        .local_description()
        .await
        .context("no local description")?
        .sdp;
    ws.send(Message::text(
        json!({ "t": "offer", "sdp": offer_sdp }).to_string(),
    ))
    .await?;
    let reply = next_json(&mut ws, Duration::from_secs(15)).await?;
    if reply["t"] == "error" {
        bail!(
            "{}",
            reply["msg"].as_str().unwrap_or("the computer refused")
        );
    }
    ensure!(
        reply["t"] == "answer",
        "unexpected reply from glassdesk.dev"
    );
    let answer_sdp = reply["sdp"].as_str().unwrap_or_default().to_string();
    let sig = reply["sig"].as_str().unwrap_or_default();
    ensure!(
        crate::remote::verify(
            key,
            &crate::remote::signed_payload(&offer_sdp, &answer_sdp),
            sig
        ),
        "couldn't verify that computer's identity; not connecting"
    );
    pc.set_remote_description(RTCSessionDescription::answer(answer_sdp)?)
        .await?;
    let _ = ws.close(None).await;
    opened(&first, Duration::from_secs(20))
        .await
        .context("couldn't connect to that computer (no direct path or relay)")?;
    Ok(Peer {
        pc,
        idle: Mutex::new(vec![first]),
        state,
    })
}

async fn opened(channel: &Arc<dyn DataChannel>, wait: Duration) -> Result<()> {
    tokio::time::timeout(wait, async {
        while let Some(event) = channel.poll().await {
            match event {
                DataChannelEvent::OnOpen => return Ok(()),
                DataChannelEvent::OnClose => bail!("closed"),
                _ => {}
            }
        }
        bail!("closed")
    })
    .await
    .context("timed out")?
}

/// An idle channel that's still usable: nothing came on it since (the server ends a
/// keep-alive connection by closing it).
async fn usable(channel: &Arc<dyn DataChannel>) -> bool {
    loop {
        match tokio::time::timeout(Duration::ZERO, channel.poll()).await {
            Err(_) => return true,
            Ok(None)
            | Ok(Some(DataChannelEvent::OnClose))
            | Ok(Some(DataChannelEvent::OnMessage(_))) => return false,
            Ok(Some(_)) => {}
        }
    }
}

/// One HTTP/1.1 request on a channel no other request is using; the channel goes back to
/// the pool when the reply is whole and the connection stays open.
async fn request(
    peer: &Peer,
    host: &str,
    method: &str,
    path: &str,
    ctype: &str,
    body: &[u8],
    bearer: Option<&str>,
) -> Result<(u16, Vec<u8>)> {
    let mut channel = None;
    loop {
        let next = peer.idle.lock().unwrap().pop();
        let Some(c) = next else { break };
        if usable(&c).await {
            channel = Some(c);
            break;
        }
    }
    let channel = match channel {
        Some(c) => c,
        None => {
            let c = peer
                .pc
                .create_data_channel(
                    AGENT_CHANNEL,
                    Some(RTCDataChannelInit {
                        ordered: true,
                        ..Default::default()
                    }),
                )
                .await?;
            opened(&c, Duration::from_secs(15))
                .await
                .context("couldn't open a channel to that computer")?;
            c
        }
    };
    let auth = bearer
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let mut bytes = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json, text/event-stream\r\n\
         Content-Type: {ctype}\r\nContent-Length: {}\r\n{auth}\r\n",
        body.len()
    )
    .into_bytes();
    bytes.extend_from_slice(body);
    for part in bytes.chunks(CHUNK) {
        let _ = channel.writable().await;
        channel.send(BytesMut::from(part)).await?;
    }
    let mut reply = Vec::new();
    let read = async {
        while let Some(event) = channel.poll().await {
            match event {
                DataChannelEvent::OnMessage(m) if m.is_string => {
                    if &m.data[..] == b"end" {
                        return false;
                    }
                }
                DataChannelEvent::OnMessage(m) => {
                    reply.extend_from_slice(&m.data);
                    if whole(&reply) {
                        return true;
                    }
                }
                DataChannelEvent::OnClose => return false,
                _ => {}
            }
        }
        false
    };
    let keep = tokio::time::timeout(CALL_WAIT, read)
        .await
        .context("no answer from that computer")?;
    let parsed = parse_response(&reply)?;
    if keep {
        peer.idle.lock().unwrap().push(channel);
    }
    Ok(parsed)
}

/// Whether `raw` holds a whole reply: its headers and the body they say it has.
fn whole(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let Ok(head) = std::str::from_utf8(&raw[..end]) else {
        return false;
    };
    let header = |name: &str| {
        head.split("\r\n").skip(1).find_map(|l| {
            l.split_once(':')
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim().to_ascii_lowercase())
        })
    };
    let body = &raw[end + 4..];
    if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        return body.ends_with(b"0\r\n\r\n");
    }
    match header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(n) => body.len() >= n,
        // Read to the end of the connection.
        None => false,
    }
}

/// Status and body of an HTTP/1.1 response (plain or chunked).
fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("the connection to that computer dropped")?;
    let head = std::str::from_utf8(&raw[..end]).context("bad reply")?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .context("bad reply")?;
    let chunked = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });
    let mut body = &raw[end + 4..];
    if !chunked {
        return Ok((status, body.to_vec()));
    }
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("bad chunk")?;
        let size_text = std::str::from_utf8(&body[..line_end])?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Ok((status, out));
        }
        ensure!(body.len() >= size, "cut-off chunk");
        out.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or_default();
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

// ---- A linked computer ----

pub struct Linked {
    saved: Mutex<Saved>,
    /// The name its agents server answers to (crate::remote::agent_host_for).
    host: String,
    peer: tokio::sync::Mutex<Option<Arc<Peer>>>,
    access: Mutex<Option<(String, Instant)>>,
}

impl Linked {
    fn new(saved: Saved) -> Result<Self> {
        let host = crate::remote::agent_host_for(&b64url_decode(&saved.key).context("bad key")?);
        Ok(Self {
            saved: Mutex::new(saved),
            host,
            peer: tokio::sync::Mutex::new(None),
            access: Mutex::new(None),
        })
    }

    pub fn name(&self) -> String {
        self.saved.lock().unwrap().name.clone()
    }

    async fn peer(&self) -> Result<Arc<Peer>> {
        let mut slot = self.peer.lock().await;
        if let Some(p) = slot.as_ref().filter(|p| p.alive()) {
            return Ok(p.clone());
        }
        let (base, key) = {
            let s = self.saved.lock().unwrap();
            (s.base.clone(), s.key.clone())
        };
        let p = Arc::new(open(&base, &key).await?);
        *slot = Some(p.clone());
        Ok(p)
    }

    /// A request, once more on a new connection if the old one had gone.
    async fn request(
        &self,
        method: &str,
        path: &str,
        ctype: &str,
        body: &[u8],
        bearer: Option<&str>,
    ) -> Result<(u16, Vec<u8>)> {
        let peer = self.peer().await?;
        match request(&peer, &self.host, method, path, ctype, body, bearer).await {
            Ok(r) => Ok(r),
            Err(_) if !peer.alive() => {
                *self.peer.lock().await = None;
                let peer = self.peer().await?;
                request(&peer, &self.host, method, path, ctype, body, bearer).await
            }
            Err(e) => Err(e),
        }
    }

    async fn token(&self, renew: bool) -> Result<String> {
        if !renew
            && let Some((t, at)) = self
                .access
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(_, at)| at.elapsed() < ACCESS_FOR)
        {
            let _ = at;
            return Ok(t.clone());
        }
        let (client_id, refresh) = {
            let s = self.saved.lock().unwrap();
            (s.client_id.clone(), s.refresh.clone())
        };
        let body = form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ]);
        let (status, reply) = self
            .request(
                "POST",
                "/oauth/token",
                "application/x-www-form-urlencoded",
                body.as_bytes(),
                None,
            )
            .await?;
        let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
        if status != 200 {
            bail!(
                "{} no longer lets this agent in ({}): connect again (a new agent link, or connect with computer for one on your account)",
                self.name(),
                v["error_description"].as_str().unwrap_or("refused")
            );
        }
        let access = v["access_token"]
            .as_str()
            .context("no access token")?
            .to_string();
        if let Some(r) = v["refresh_token"].as_str() {
            let mut s = self.saved.lock().unwrap();
            s.refresh = r.to_string();
            save(&s)?;
        }
        *self.access.lock().unwrap() = Some((access.clone(), Instant::now()));
        Ok(access)
    }

    /// One JSON-RPC call to its `/mcp`, signing in again once if the token went stale.
    async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let body =
            json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
        let mut renew = false;
        loop {
            let token = self.token(renew).await?;
            let (status, reply) = self
                .request(
                    "POST",
                    "/mcp",
                    "application/json",
                    body.as_bytes(),
                    Some(&token),
                )
                .await?;
            if status == 401 && !renew {
                renew = true;
                continue;
            }
            let v: Value = serde_json::from_slice(&reply)
                .with_context(|| format!("bad reply from {} ({status})", self.name()))?;
            if let Some(e) = v.get("error") {
                bail!("{}", e["message"].as_str().unwrap_or("refused"));
            }
            return Ok(v["result"].clone());
        }
    }

    /// A tool on that computer: its content, or what went wrong (as `glass mcp` reports it).
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<Vec<Value>, String> {
        let mut args = args.clone();
        if let Some(o) = args.as_object_mut() {
            o.remove("machine");
        }
        let result = runtime()
            .block_on(self.rpc("tools/call", json!({ "name": name, "arguments": args })))
            .map_err(|e| format!("{e:#}"))?;
        let content = result["content"].as_array().cloned().unwrap_or_default();
        if result["isError"] == true {
            let msg: Vec<&str> = content.iter().filter_map(|c| c["text"].as_str()).collect();
            return Err(msg.join("\n"));
        }
        Ok(content)
    }
}

// ---- The computers linked so far ----

fn registry() -> &'static Mutex<Vec<Arc<Linked>>> {
    static ALL: OnceLock<Mutex<Vec<Arc<Linked>>>> = OnceLock::new();
    ALL.get_or_init(|| {
        Mutex::new(
            load()
                .into_iter()
                .filter_map(|s| Linked::new(s).ok().map(Arc::new))
                .collect(),
        )
    })
}

/// The linked computer called `name` (any case).
pub fn find(name: &str) -> Option<Arc<Linked>> {
    let lower = name.trim().to_lowercase();
    registry()
        .lock()
        .unwrap()
        .iter()
        .find(|l| l.name().to_lowercase() == lower)
        .cloned()
}

pub fn names() -> Vec<String> {
    registry()
        .lock()
        .unwrap()
        .iter()
        .map(|l| l.name())
        .collect()
}

/// `connect`: trades an agent link for a grant and remembers the computer. Returns its name.
pub fn connect(link: &str) -> Result<String> {
    // Never hangs the agent: whatever goes wrong on the way, it hears about it.
    runtime().block_on(async {
        tokio::time::timeout(CONNECT_WAIT, connect_async(link))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("couldn't reach that computer in {}s; is Glass running there?", CONNECT_WAIT.as_secs())))
    })
}

/// How long connecting may take, all steps together.
const CONNECT_WAIT: Duration = Duration::from_secs(90);

async fn connect_async(link: &str) -> Result<String> {
    let p = parse(link)?;
    let code = p.code.clone().context(
        "that link is for a person's browser. Ask the computer's owner for an agent link: glass link --agent (or Glass › Invite an agent)",
    )?;
    let peer = open(&p.base, &p.key).await?;
    sign_in(peer, p.base, p.key, crate::grants::LINK_GRANT, &[("code", &code)]).await
}

/// `connect` to a computer on the account this computer's Glass is signed in to, by name: the
/// owner's passkey, in their browser, says yes to this agent. Returns its name.
pub fn connect_account(name: &str) -> Result<String> {
    let list = crate::account::computers()?
        .context("this computer's Glass isn't signed in to your account: glass account sign-in (or Glass › Settings › Your account)")?;
    let lower = name.trim().to_lowercase();
    let c = list.iter().find(|c| c.name.to_lowercase() == lower).with_context(|| {
        let names: Vec<_> = list.iter().map(|c| c.name.as_str()).collect();
        format!("no computer called {name:?} on your account (it has: {})", names.join(", "))
    })?;
    ensure!(c.online, "{} is offline", c.name);
    let (base, key) = (crate::remote::base().trim_end_matches('/').to_string(), c.key.clone());
    let mut raw = [0u8; 32];
    crate::control::getrandom(&mut raw)?;
    let secret = b64url(&raw);
    let id = crate::remote::id_for(&b64url_decode(&key).context("bad key")?);
    let url = format!("{base}/computers#grant={id}.{}", crate::actions::grant_hash(&secret));
    runtime().block_on(async {
        tokio::time::timeout(ACCOUNT_WAIT, async {
            let peer = open(&base, &key).await?;
            open_browser(&url);
            sign_in(peer, base.clone(), key.clone(), crate::grants::ACCOUNT_GRANT, &[("secret", &secret)]).await
        })
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer from {} in {}s", c.name, ACCOUNT_WAIT.as_secs())))
    })
    .map_err(|e| e.context(format!("if your browser didn't open, confirm with your passkey at {url}")))
}

/// Connecting and the passkey's yes (crate::actions::GRANT_WAIT), with a little to spare.
const ACCOUNT_WAIT: Duration = Duration::from_secs(240);

/// Opens `url` in this computer's browser, for the person at it.
fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(not(any(target_os = "macos", windows)))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        tracing::warn!("couldn't open the browser: {e}");
    }
}

/// Registers this agent with the computer at the end of `peer`, trades `grant_type` (with
/// `params`) for a grant, and remembers the computer. Returns its name.
async fn sign_in(peer: Peer, base: String, key: String, grant_type: &str, params: &[(&str, &str)]) -> Result<String> {
    let host = crate::remote::agent_host_for(&b64url_decode(&key).context("bad key")?);
    let registration = json!({
        "client_name": format!("Glass MCP on {}", crate::support::computer_name()),
        "grant_types": [grant_type, "refresh_token"],
        "token_endpoint_auth_method": "none",
        "redirect_uris": [],
    })
    .to_string();
    let (status, reply) = request(
        &peer,
        &host,
        "POST",
        "/oauth/register",
        "application/json",
        registration.as_bytes(),
        None,
    )
    .await?;
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    ensure!(
        (200..300).contains(&status),
        "that computer turned this agent away: {}",
        v["error_description"]
            .as_str()
            .unwrap_or("agents are off there, or its Glass is too old for agent links")
    );
    let client_id = v["client_id"].as_str().context("no client id")?.to_string();
    let mut pairs = vec![("grant_type", grant_type), ("client_id", client_id.as_str())];
    pairs.extend_from_slice(params);
    let body = form(&pairs);
    let (status, reply) = request(
        &peer,
        &host,
        "POST",
        "/oauth/token",
        "application/x-www-form-urlencoded",
        body.as_bytes(),
        None,
    )
    .await?;
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    ensure!(
        status == 200,
        "{}",
        v["error_description"]
            .as_str()
            .unwrap_or("that link didn't work")
    );
    let access = v["access_token"]
        .as_str()
        .context("no access token")?
        .to_string();
    let refresh = v["refresh_token"]
        .as_str()
        .context("no refresh token")?
        .to_string();
    // Its name, as it gives it.
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": crate::mcp::PROTOCOL, "capabilities": {}, "clientInfo": { "name": "glass-mcp", "version": env!("CARGO_PKG_VERSION") } } })
    .to_string();
    let (_, reply) = request(
        &peer,
        &host,
        "POST",
        "/mcp",
        "application/json",
        init.as_bytes(),
        Some(&access),
    )
    .await?;
    let v: Value = serde_json::from_slice(&reply).unwrap_or_default();
    let title = v["result"]["serverInfo"]["title"].as_str().unwrap_or("");
    let mut name = title
        .strip_prefix("Glass on ")
        .unwrap_or(title)
        .trim()
        .to_string();
    if name.is_empty() {
        name = format!("linked-{}", &host[..6]);
    }
    // Another linked computer by that name: this one gets a number.
    let taken = |n: &str| {
        names().iter().any(|m| {
            m.eq_ignore_ascii_case(n)
                && find(m).is_some_and(|l| l.saved.lock().unwrap().key != key)
        })
    };
    if taken(&name) {
        let base = name.clone();
        name = (2..)
            .map(|i| format!("{base} ({i})"))
            .find(|n| !taken(n))
            .unwrap();
    }
    let saved = Saved {
        name: name.clone(),
        base,
        key,
        client_id,
        refresh,
    };
    save(&saved)?;
    let linked = Linked::new(saved)?;
    *linked.access.lock().unwrap() = Some((access, Instant::now()));
    *linked.peer.lock().await = Some(Arc::new(peer));
    let mut all = registry().lock().unwrap();
    all.retain(|l| l.saved.lock().unwrap().key != linked.saved.lock().unwrap().key);
    all.push(Arc::new(linked));
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_read_their_computer_and_code() {
        let key = crate::remote::b64url(&[4u8; 65]);
        let p = parse(&format!("https://glassdesk.dev/app/#r={key}&a=gak_abc")).unwrap();
        assert_eq!(
            p,
            Parsed {
                base: "https://glassdesk.dev".into(),
                key: key.clone(),
                code: Some("gak_abc".into())
            }
        );
        assert_eq!(
            parse(&format!(" https://glassdesk.dev/app/#r={key} "))
                .unwrap()
                .code,
            None
        );
        assert!(parse("https://glassdesk.dev/app/#r=short").is_err());
        assert!(parse("https://example.com/").is_err());
    }

    #[test]
    fn replies_read_plain_and_chunked() {
        let plain = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}";
        assert_eq!(parse_response(plain).unwrap(), (200, b"{}".to_vec()));
        let chunked = b"HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=y\r\nde\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked).unwrap(), (401, b"abcde".to_vec()));
        assert!(parse_response(b"HTTP/1.1 200 OK\r\n").is_err());
    }

    #[test]
    fn forms_are_encoded() {
        assert_eq!(
            form(&[("a b", "x=y&z"), ("c", "glr_A-b_c.~")]),
            "a%20b=x%3Dy%26z&c=glr_A-b_c.~"
        );
    }
}
