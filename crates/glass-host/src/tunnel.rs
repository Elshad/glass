//! TCP tunnels: the owner's Glass app (`glass tunnel`) forwards a port on their own
//! computer to one this computer can reach (its Remote Desktop, a database, a dev server),
//! over the session's control stream, so it works on the tailnet and from anywhere alike.
//! Owner only, and off wherever policy turns the terminal off: a shell reaches the same.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{self, UnboundedSender};

use crate::control::ServerMsg;

/// Bytes per message out: big enough for throughput, small enough not to hold up the
/// session's other messages for long.
const CHUNK: usize = 32 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ClientTunnel {
    /// Connect to `host:port` (this computer when no host) as tunnel `id`.
    Open {
        id: u64,
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    /// Bytes for it, base64.
    Data { id: u64, data: String },
    /// The viewer's side closed.
    Close { id: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum ServerTunnel {
    Opened { id: u64 },
    /// Bytes from it, base64.
    Data { id: u64, data: String },
    /// This side closed (or never connected: `error` says why).
    Closed {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

/// A session's open tunnels; they close with it.
#[derive(Default)]
pub struct Tunnels {
    open: HashMap<u64, UnboundedSender<Vec<u8>>>,
}

impl Tunnels {
    pub fn handle(&mut self, msg: ClientTunnel, out: UnboundedSender<ServerMsg>) {
        match msg {
            ClientTunnel::Open { id, port, host } => {
                let (tx, rx) = mpsc::unbounded_channel();
                self.open.insert(id, tx);
                tokio::spawn(run(id, host.unwrap_or_else(|| "127.0.0.1".into()), port, rx, out));
            }
            ClientTunnel::Data { id, data } => {
                if let (Some(tx), Ok(bytes)) = (self.open.get(&id), B64.decode(data.as_bytes())) {
                    let _ = tx.send(bytes);
                }
            }
            ClientTunnel::Close { id } => {
                self.open.remove(&id);
            }
        }
    }
}

async fn run(id: u64, host: String, port: u16, mut rx: mpsc::UnboundedReceiver<Vec<u8>>, out: UnboundedSender<ServerMsg>) {
    let send = |m| {
        let _ = out.send(ServerMsg::Tunnel(m));
    };
    let stream = match tokio::time::timeout(Duration::from_secs(10), tokio::net::TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return send(ServerTunnel::Closed { id, error: Some(format!("Can't reach {host}:{port} from there: {e}")) }),
        Err(_) => return send(ServerTunnel::Closed { id, error: Some(format!("{host}:{port} didn't answer")) }),
    };
    tracing::info!("tunnel {id}: to {host}:{port}");
    let _ = stream.set_nodelay(true);
    send(ServerTunnel::Opened { id });
    let (mut r, mut w) = stream.into_split();
    let up = async {
        while let Some(bytes) = rx.recv().await {
            if w.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    };
    let down = async {
        let mut buf = vec![0u8; CHUNK];
        while let Ok(n @ 1..) = r.read(&mut buf).await {
            send(ServerTunnel::Data { id, data: B64.encode(&buf[..n]) });
        }
        // Nothing more from this side; the viewer's can still finish what it's sending.
        send(ServerTunnel::Closed { id, error: None });
    };
    // Until both directions finish, or the session ends.
    tokio::select! {
        _ = async { tokio::join!(up, down) } => {}
        _ = out.closed() => {}
    }
    tracing::info!("tunnel {id}: closed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn carries_bytes_both_ways_and_says_when_it_cant_connect() {
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = echo.accept().await.unwrap();
            let mut buf = [0u8; 5];
            s.read_exact(&mut buf).await.unwrap();
            s.write_all(&buf.to_ascii_uppercase()).await.unwrap();
        });
        let (out, mut msgs) = mpsc::unbounded_channel();
        let mut tunnels = Tunnels::default();
        tunnels.handle(ClientTunnel::Open { id: 1, port, host: None }, out.clone());
        let mut next = async || match msgs.recv().await.unwrap() {
            ServerMsg::Tunnel(t) => t,
            _ => unreachable!(),
        };
        assert!(matches!(next().await, ServerTunnel::Opened { id: 1 }));
        tunnels.handle(ClientTunnel::Data { id: 1, data: B64.encode(b"hello") }, out.clone());
        match next().await {
            ServerTunnel::Data { id: 1, data } => assert_eq!(B64.decode(data).unwrap(), b"HELLO"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(next().await, ServerTunnel::Closed { id: 1, error: None }));

        // Nothing listening there.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        tunnels.handle(ClientTunnel::Open { id: 2, port, host: None }, out);
        assert!(matches!(next().await, ServerTunnel::Closed { id: 2, error: Some(_) }));
    }
}
