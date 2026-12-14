//! The viewer's end of a TCP tunnel (see `crate::tunnel`): a port on this computer that
//! reaches one on, or near, the other. `glass tunnel`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::tunnel::ServerTunnel;

use super::{Session, Status, Viewer};

/// What the other side said about one tunnel.
pub(super) type Inbox = mpsc::UnboundedSender<ServerTunnel>;

impl Viewer {
    /// A tunnel message from the host, to its connection here.
    pub(super) fn tunnel_msg(&self, msg: &serde_json::Value) {
        let Ok(t) = serde_json::from_value::<ServerTunnel>(msg.clone()) else { return };
        let id = match &t {
            ServerTunnel::Opened { id } | ServerTunnel::Data { id, .. } | ServerTunnel::Closed { id, .. } => *id,
        };
        let mut open = self.tunnels.lock().unwrap();
        if let Some(tx) = open.get(&id) {
            let _ = tx.send(t);
        }
        if matches!(msg["op"].as_str(), Some("closed")) {
            open.remove(&id);
        }
    }

    /// A new session: the host's ends of the old one's tunnels are gone.
    pub(super) fn tunnels_lost(&self) {
        self.tunnels.lock().unwrap().clear();
    }
}

impl Session {
    /// Listens on `local` (0: any free port) on this computer, and carries each connection
    /// made to it to `port` on the other computer (or on `host`, an address it can reach).
    pub async fn forward(&self, local: u16, host: Option<String>, port: u16) -> Result<SocketAddr> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", local)).await.with_context(|| format!("port {local} here"))?;
        let addr = listener.local_addr()?;
        let (tx, viewer) = (self.tx.clone(), self.viewer.clone());
        tokio::spawn(async move {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            while let Ok((sock, _)) = listener.accept().await {
                if tx.is_closed() {
                    return;
                }
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                let (in_tx, in_rx) = mpsc::unbounded_channel();
                viewer.tunnels.lock().unwrap().insert(id, in_tx);
                let control = {
                    let tx = tx.clone();
                    move |v: serde_json::Value| {
                        let _ = tx.send(super::net::Out::Control(v));
                    }
                };
                control(json!({ "t": "tunnel", "op": "open", "id": id, "port": port, "host": host }));
                tokio::spawn(pipe(id, sock, in_rx, control, viewer.clone()));
            }
        });
        Ok(addr)
    }
}

async fn pipe(id: u64, sock: tokio::net::TcpStream, mut rx: mpsc::UnboundedReceiver<ServerTunnel>, control: impl Fn(serde_json::Value), viewer: Arc<Viewer>) {
    let opened = tokio::time::timeout(Duration::from_secs(15), rx.recv()).await;
    match opened {
        Ok(Some(ServerTunnel::Opened { .. })) => {}
        Ok(Some(ServerTunnel::Closed { error, .. })) => {
            eprintln!("{}", error.unwrap_or_else(|| "The other computer closed it.".into()));
            return;
        }
        _ => {
            eprintln!("The other computer didn't open the tunnel.");
            viewer.tunnels.lock().unwrap().remove(&id);
            return;
        }
    }
    let _ = sock.set_nodelay(true);
    let (mut r, mut w) = sock.into_split();
    let up = async {
        let mut buf = vec![0u8; 32 * 1024];
        while let Ok(n @ 1..) = r.read(&mut buf).await {
            control(json!({ "t": "tunnel", "op": "data", "id": id, "data": B64.encode(&buf[..n]) }));
        }
        control(json!({ "t": "tunnel", "op": "close", "id": id }));
    };
    let down = async {
        while let Some(ServerTunnel::Data { data, .. }) = rx.recv().await {
            let Ok(bytes) = B64.decode(data) else { break };
            if w.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    };
    tokio::join!(up, down);
    viewer.tunnels.lock().unwrap().remove(&id);
}

/// `glass tunnel`: forwards a local port to the other computer until stopped (Ctrl+C).
pub async fn run(target: &str, token: Option<String>, port: u16, local: u16, host: Option<String>, rdp: bool) -> Result<()> {
    let session = Session::start(&tokio::runtime::Handle::current(), {
        let mut t = super::Target::from_url(target).with_context(|| format!("{target} isn't an address or Glass link"))?;
        t.token = token.or(t.token);
        t
    });
    // No picture or sound: just the connection.
    session.viewer.audio_on.store(false, Ordering::Relaxed);
    session.viewer.video_on.store(false, Ordering::Relaxed);
    loop {
        match session.viewer.status() {
            Status::Live => break,
            Status::Refused(m) => anyhow::bail!("{m}"),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let welcome = session.viewer.welcome.lock().unwrap().clone().unwrap_or_default();
    anyhow::ensure!(
        welcome["features"]["tunnels"].as_bool().unwrap_or(false),
        "{} doesn't offer tunnels: it needs a newer Glass, you need to be its owner, and its organization has to allow the terminal",
        session.target.name
    );
    let addr = session.forward(local, host.clone(), port).await?;
    let there = format!("{}:{port}", host.as_deref().unwrap_or(&session.target.name));
    println!("{addr} → {there}. Ctrl+C to stop.");
    if rdp {
        open_rdp(addr)?;
    }
    tokio::signal::ctrl_c().await?;
    Ok(())
}

/// Opens this computer's Remote Desktop client at the tunnel.
fn open_rdp(addr: SocketAddr) -> Result<()> {
    #[cfg(windows)]
    std::process::Command::new("mstsc").arg(format!("/v:{addr}")).spawn()?;
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(format!("rdp://full%20address=s%3A{addr}")).spawn()?;
    #[cfg(target_os = "linux")]
    std::process::Command::new("xfreerdp").arg(format!("/v:{addr}")).spawn().context("xfreerdp isn't installed; connect your Remote Desktop client to the address above")?;
    Ok(())
}
