//! WebTransport session handling plus the HTTP(S) server for the web client.

use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::Json;
use axum::http::{HeaderValue, header};
use axum::routing::{get, post};
use glass_proto::{
    INPUT_EVENT_LEN, InputEvent, KIND_KEYFRAME_REQUEST, KIND_MIC, KIND_NACK, KIND_PING, MAX_STREAMS,
};
use tokio::sync::{broadcast, mpsc};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use tracing::{info, warn};
use wtransport::config::Ipv6DualStackConfig;
use wtransport::endpoint::endpoint_side::Server;
use wtransport::endpoint::IncomingSession;
use wtransport::tls::Sha256DigestFmt;
use wtransport::{Endpoint, Identity, RecvStream, SendStream, ServerConfig};

use crate::audio::AudioPackets;
use crate::clock::now_us;
use crate::control::{self, ClientMsg, STREAM_CLIPBOARD, STREAM_FILE, STREAM_INPUT, ServerMsg};
use crate::files;
use crate::media::EncodedFrame;
use crate::media::{Clipboard, InputSink, Layout, VideoSource};
use crate::tailscale;

pub struct Shared {
    pub frames: broadcast::Sender<Arc<EncodedFrame>>,
    pub injector: Mutex<Box<dyn InputSink>>,
    pub video: Arc<dyn VideoSource>,
    pub clipboard: Arc<dyn Clipboard>,
    /// Host-wide events fanned out to every authenticated session's control stream.
    pub events: broadcast::Sender<ServerMsg>,
    /// Read on every sign-in, so `glass token --reset` takes effect without a restart.
    pub token_file: PathBuf,
    /// Failed sign-ins per address, for brute-force protection.
    pub auth_failures:
        Mutex<std::collections::HashMap<std::net::IpAddr, (u32, std::time::Instant)>>,
    /// Tailnet login of this computer's owner. Filled in later if Tailscale wasn't up yet.
    pub tailnet_owner: tailscale::TailnetOwner,
    pub audio: AudioPackets,
    pub rate: Mutex<crate::rate::RateControl>,
}

pub struct TlsFiles {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// How often the self-signed WebTransport certificate is checked for replacement. Short,
/// as timers stop while the computer sleeps: the check itself goes by the wall clock.
const SELF_SIGNED_CHECK: Duration = Duration::from_secs(300);
/// The self-signed certificate is valid for 14 days and replaced once it's this old.
const SELF_SIGNED_MAX_AGE: Duration = Duration::from_secs(10 * 86400);

pub async fn run(
    shared: Arc<Shared>,
    web_dir: PathBuf,
    // The usual web port, where other machines' hosts are probed.
    http_port: u16,
    http_listeners: Vec<std::net::TcpListener>,
    https_listeners: Vec<std::net::TcpListener>,
    listen: crate::listen::Listen,
    wt_port: u16,
    wt_host: Option<String>,
    tls: Option<TlsFiles>,
    client_log: PathBuf,
    extra_routes: Option<axum::Router>,
) -> Result<()> {
    // Quick support's helper links outlive a `glass support` that was killed: take them,
    // and the access they gave, away once it's gone.
    {
        let file = crate::access::file_for(&shared.token_file);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(10));
                match crate::support::reap_orphans(&file) {
                    Ok(0) => {}
                    Ok(n) => info!("support: removed {n} helper link(s) left by an ended glass support"),
                    Err(e) => warn!("support: couldn't clean up helper links: {e:#}"),
                }
            }
        });
    }
    let (identity, issued) = match &tls {
        Some(t) => {
            let identity = Identity::load_pemfiles(&t.cert, &t.key).await?;
            check_identity(&identity).with_context(|| format!("{} and {}", t.cert.display(), t.key.display()))?;
            (identity, None)
        }
        None => {
            let (identity, issued) = self_signed_identity(wt_host.as_deref()).await?;
            (identity, Some(issued))
        }
    };

    // The usual port, or the next free one: clients learn it from /config.json.
    // Every listen address shares that port. The default is one dual-stack socket.
    let (endpoints, wt_port) = bind_wt(&identity, &listen, wt_port)?;
    let endpoints = Arc::new(endpoints);
    // Only for the self-signed identity (its hash goes to viewers); a real cert validates normally.
    let self_signed = issued.map(|issued| {
        Arc::new(SelfSigned {
            endpoints: endpoints.clone(),
            listen: listen.clone(),
            port: wt_port,
            wt_host: wt_host.clone(),
            current: Mutex::new((identity_hash(&identity), issued)),
            renewing: tokio::sync::Mutex::new(()),
        })
    });
    if let Some(s) = &self_signed {
        tokio::spawn(s.clone().keep_renewed());
    }
    let wt_where = match &listen {
        crate::listen::Listen::Default => "0.0.0.0 and [::]".to_string(),
        other => crate::listen::describe(other),
    };
    info!("WebTransport listening on {wt_where} udp/{wt_port}");
    crate::remote::watch(wt_port, listen.wt_dial());
    crate::cursor::start(shared.clone());
    // Fleet's scripts and the microphone belong to a signed-in user, not the sign-in screen.
    if !crate::signin::active() {
        crate::fleet::watch();
        // What the computer is playing, for viewers' media controls (while anyone is connected).
        crate::now_playing::watch(shared.events.clone());
        // Files copied here, for viewers to take.
        files::clip_files::watch(shared.clipboard.clone(), shared.events.clone());
        // A plain wallpaper while viewed, and locking once everyone's left (if asked for).
        crate::unattended::watch();
        // A Remote Desktop session that loses its client loses its screen: say so.
        #[cfg(windows)]
        crate::platform::rdp::watch(shared.events.clone());
        // A mic left on when the host last stopped left BlackHole as the default input.
        crate::mic::recover();
    }

    crate::origin::start(wt_host.as_deref()).await;
    crate::wol::prefetch_own_macs();
    // The name the web port's certificate is for: `tailscale cert` names its files by it.
    let nearby_tls_name = tls.as_ref().map(|t| {
        wt_host.clone().or_else(|| t.cert.file_stem().and_then(|s| s.to_str()).filter(|s| s.ends_with(".ts.net")).map(str::to_string))
    });
    let nearby_listen = listen.clone();
    let version_dir = web_dir.clone();
    let config_tls_name = nearby_tls_name.clone().flatten();
    let client_config = move || {
        let (wt_host, self_signed, tls_name) = (wt_host.clone(), self_signed.clone(), config_tls_name.clone());
        let version = web_version(&version_dir);
        async move {
            // A host that slept past the renewal date replaces it before a viewer pins it.
            let cert_hash = match self_signed {
                Some(s) => {
                    s.renew_if_due().await;
                    Some(s.hash())
                }
                None => None,
            };
            Json(serde_json::json!({
                "wtPort": wt_port,
                "wtHost": wt_host,
                // Who this is, for an app that remembers it (and finds it again over a VPN).
                "self": crate::nearby::proof(cert_hash.as_deref(), tls_name.as_deref()),
                "certHash": cert_hash,
                "version": version,
                // For Wake-on-LAN from another host on this LAN.
                "macs": crate::wol::own_macs(),
                // The sign-in screen offers single sign-on.
                "sso": crate::oidc::enabled(),
                "ldap": crate::ldap::enabled(),
            }))
        }
    };
    let _ = SHARED.set(shared.clone());
    let _ = CLIENT_LOG.set(client_log.clone());
    let machines_cache: MachinesCache = Arc::new(tokio::sync::Mutex::new(None));
    let manifest_cache = machines_cache.clone();
    let manifest_dir = web_dir.clone();
    // The sign-in host (SYSTEM) serves the viewer and nothing else: forwarded ports, the
    // admin console, single sign-on, agents and file links would all act as SYSTEM.
    let extras = if crate::signin::active() {
        axum::Router::new()
    } else {
        axum::Router::new()
            .merge(crate::forward::routes())
            .merge(crate::oidc::routes())
            .merge(crate::admin::routes())
            .merge(crate::ldap::routes())
            .merge(crate::scim::routes())
            .merge(crate::acl::routes())
            .merge(crate::computer::routes())
            .merge(crate::oauth::routes())
            .merge(crate::push::routes())
            .merge(crate::browse::routes())
    };
    let app = axum::Router::new()
        .merge(extra_routes.unwrap_or_default())
        .merge(extras)
        .route("/config.json", get(client_config))
        .route(
            "/manifest.webmanifest",
            get(move || manifest(manifest_dir.clone(), manifest_cache.clone(), http_port, wt_port)),
        )
        .route(
            "/machines.json",
            get(move || machines(machines_cache.clone(), http_port, wt_port)),
        )
        .route(
            "/log",
            post(move |body: String| append_client_log(client_log.clone(), body)),
        )
        .fallback_service(ServeDir::new(web_dir))
        // The client is tiny and changes often; never let a stale worker linger.
        .layer(SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store"),
        ))
        // Before anything else: no other site's page, and no rebound host name.
        .layer(axum::middleware::from_fn(crate::origin::check));
    // Agents from anywhere: only the OAuth and MCP routes, on this computer alone, for
    // Tailscale Funnel to publish (glass agents public on). This listener is loopback-only
    // and does not follow --bind.
    if !crate::signin::active() {
        crate::oauth::serve_public();
    }
    let web_port = http_listeners
        .first()
        .context("no web listener")?
        .local_addr()?
        .port();
    let scheme = if tls.is_some() { "https" } else { "http" };
    // Found by other computers on this network, when it listens there and (over HTTPS) has
    // a name its certificate is good for.
    let on_lan = match &nearby_listen {
        crate::listen::Listen::Default => true,
        crate::listen::Listen::Explicit(ips) => ips.iter().any(|ip| !ip.is_loopback() && !tailscale::is_tailscale_ip(*ip)),
    };
    match nearby_tls_name {
        _ if !on_lan => {}
        None => crate::nearby::announce(web_port, None),
        Some(Some(name)) => crate::nearby::announce(web_port, Some(name)),
        Some(None) => info!("nearby: not announcing (no name known for the certificate; pass --wt-host)"),
    }
    if !https_listeners.is_empty() {
        info!(
            "web client at https://<host>/ (port {})",
            https_listeners[0].local_addr()?.port()
        );
    }
    info!("web client at {scheme}://<host>:{web_port}");
    let rustls = match &tls {
        Some(t) => {
            Some(axum_server::tls_rustls::RustlsConfig::from_pem_file(&t.cert, &t.key).await?)
        }
        None => None,
    };
    spawn_web(https_listeners, app.clone(), rustls.clone());
    spawn_web(http_listeners, app, rustls);
    #[cfg(any(target_os = "macos", windows))]
    if !crate::testmode::enabled() {
        tokio::spawn(watch_displays(shared.clone()));
    }

    loop {
        let (incoming, _, _) =
            futures_util::future::select_all(endpoints.iter().map(|ep| Box::pin(ep.accept()))).await;
        let shared = shared.clone();
        tokio::spawn(async move {
            if let Err(e) = session(incoming, shared).await {
                info!("session ended: {e:#}");
            }
        });
    }
}

fn spawn_web(
    listeners: Vec<std::net::TcpListener>,
    app: axum::Router,
    tls: Option<axum_server::tls_rustls::RustlsConfig>,
) {
    for listener in listeners {
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        if let Err(e) = listener.set_nonblocking(true) {
            warn!("port {port}: {e}");
            continue;
        }
        let app = app.clone();
        let tls = tls.clone();
        tokio::spawn(async move {
            let result = serve_one(listener, app, tls).await;
            if let Err(e) = result {
                tracing::error!("web server on port {port} stopped: {e}");
            }
        });
    }
}

async fn serve_one(
    listener: std::net::TcpListener,
    app: axum::Router,
    tls: Option<axum_server::tls_rustls::RustlsConfig>,
) -> Result<()> {
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    match tls {
        Some(cfg) => {
            axum_server::from_tcp_rustls(listener, cfg)?
                .serve(service)
                .await?;
        }
        None => {
            axum_server::from_tcp(listener)?.serve(service).await?;
        }
    }
    Ok(())
}

enum WtBind {
    Default,
    Address(IpAddr),
}

enum WtBindError {
    /// The address isn't assigned on this machine; another port won't help.
    AddrNotAvailable(String),
    /// Port taken, or another error worth trying the next port for.
    Unavailable(std::io::Error),
    Config(anyhow::Error),
}

fn bind_wt(
    identity: &Identity,
    listen: &crate::listen::Listen,
    first_port: u16,
) -> Result<(Vec<Endpoint<Server>>, u16)> {
    let last = first_port.saturating_add(crate::PORT_TRIES - 1);
    let mut last_err = None;
    for port in first_port..=last {
        match bind_wt_endpoints(identity, listen, port) {
            Ok(endpoints) => return Ok((endpoints, port)),
            Err(WtBindError::AddrNotAvailable(msg)) => anyhow::bail!("{msg}"),
            Err(WtBindError::Config(err)) => return Err(err),
            Err(WtBindError::Unavailable(err)) => {
                warn!("udp/{port} unavailable ({err}); trying the next port");
                last_err = Some(err);
            }
        }
    }
    let why = last_err.map(|e| format!(" ({e})")).unwrap_or_default();
    anyhow::bail!("UDP ports {first_port}–{last} are all in use{why}; free one or pass --wt-port")
}

fn bind_wt_endpoints(
    identity: &Identity,
    listen: &crate::listen::Listen,
    port: u16,
) -> Result<Vec<Endpoint<Server>>, WtBindError> {
    let specs = wt_specs(listen);
    let mut endpoints = Vec::with_capacity(specs.len());
    for spec in specs {
        let config = wt_server_config(identity, port, &spec)?;
        match Endpoint::server(config) {
            Ok(endpoint) => endpoints.push(endpoint),
            Err(err) if err.kind() == std::io::ErrorKind::AddrNotAvailable => {
                return Err(WtBindError::AddrNotAvailable(format!(
                    "can't listen on udp/{port} ({err}). Check --bind or `glass config bind`."
                )));
            }
            Err(err) => return Err(WtBindError::Unavailable(err)),
        }
    }
    Ok(endpoints)
}

/// One WebTransport socket per listen address (or one dual-stack default).
fn wt_specs(listen: &crate::listen::Listen) -> Vec<WtBind> {
    match listen {
        crate::listen::Listen::Default => vec![WtBind::Default],
        crate::listen::Listen::Explicit(ips) => ips.iter().copied().map(WtBind::Address).collect(),
    }
}

fn wt_server_config(
    identity: &Identity,
    port: u16,
    spec: &WtBind,
) -> Result<ServerConfig, WtBindError> {
    let builder = ServerConfig::builder();
    let builder = match spec {
        WtBind::Default => builder.with_bind_default(port),
        WtBind::Address(IpAddr::V4(ip)) => {
            builder.with_bind_address(SocketAddr::new(IpAddr::V4(*ip), port))
        }
        WtBind::Address(IpAddr::V6(ip)) => builder.with_bind_address_v6(
            SocketAddrV6::new(*ip, port, 0, 0),
            // IPv4 has its own socket when it's in the list. Dual-stack would take that port.
            Ipv6DualStackConfig::Deny,
        ),
    };
    // QUIC grows its window one round trip at a time from about 12 KB: on a phone's 300 ms,
    // that alone takes a second to carry the first picture.
    let mut transport = wtransport::config::QuicTransportConfig::default();
    match congestion() {
        Congestion::Cubic => {
            let mut cubic = wtransport::quinn::congestion::CubicConfig::default();
            cubic.initial_window(QUIC_INITIAL_WINDOW);
            transport.congestion_controller_factory(Arc::new(cubic));
        }
        Congestion::Bbr => {
            let mut bbr = wtransport::quinn::congestion::BbrConfig::default();
            bbr.initial_window(QUIC_INITIAL_WINDOW);
            transport.congestion_controller_factory(Arc::new(bbr));
        }
    }
    // No growing packets: on cellular it would lose the large ones, then shrink back, and the
    // fragments of a keyframe already sent could then never be sent again ("too large").
    transport.mtu_discovery_config(None);
    // What may wait to be sent (`--send-queue`, crate::flow::SendQueue).
    transport.datagram_send_buffer_size(crate::flow::send_buffer_size());
    let configured = builder
        .with_custom_transport(identity.clone_identity(), transport)
        .keep_alive_interval(Some(Duration::from_secs(2)))
        .max_idle_timeout(Some(Duration::from_secs(10)))
        .map_err(|err| WtBindError::Config(anyhow::anyhow!("WebTransport idle timeout: {err:?}")))?;
    Ok(configured.build())
}

async fn session(incoming: IncomingSession, shared: Arc<Shared>) -> Result<()> {
    let request = incoming.await?;
    // Any site's page may open a session, and the owner's devices sign in by who they are:
    // only Glass's own pages (this host's, or another of the owner's machines') may.
    if let Some(why) = crate::origin::refuse_session(request.authority(), request.origin()) {
        warn!("{}: refused a session: {why}", request.remote_address());
        request.forbidden().await;
        return Ok(());
    }
    // A WebRTC viewer arrives through the local bridge, which vouches for its real address.
    let relayed = crate::remote::relayed_peer(request.path());
    let conn = request.accept().await?;
    let peer = conn.remote_address();
    match &relayed {
        Some(r) => info!(
            "client connected: {} (remote, over WebRTC{})",
            r.peer,
            if r.rtp_video { ", video as RTP" } else { "" }
        ),
        None => info!("client connected: {peer}"),
    }
    // Its video goes out as RTP tracks (rtp.rs), not as datagrams on this session.
    let rtp_video = relayed.as_ref().is_some_and(|r| r.rtp_video);

    let authed = Arc::new(AtomicBool::new(false));
    let audio_tap = Arc::new(crate::opus_audio::AudioTap::default());
    let video_on = Arc::new(AtomicBool::new(true));
    // Which streams this viewer has had a keyframe of: before that, nothing can be decoded.
    let keyed = Arc::new(std::sync::atomic::AtomicU8::new(0));
    // Its screen's size is known (or waited for long enough). A keyframe before that is the
    // wrong size: something else restarting the encoder as a viewer joins, say.
    let sized = Arc::new(FirstSize::default());
    let perms = Arc::new(std::sync::OnceLock::new());
    let mic_on = Arc::new(AtomicBool::new(false));
    // Draws the pointer itself (crate::cursor): gets its position as datagrams. Who it is
    // when it moves the pointer, to tell it whether the pointer is where its mouse is.
    let local_cursor = Arc::new(AtomicBool::new(false));
    let text_focus = Arc::new(crate::text_focus::Watch::default());
    let driver = crate::cursor::new_driver();
    let mut cursor = crate::cursor::subscribe();
    let mut audio = shared.audio.subscribe();
    let (ctl_tx, ctl_rx) = mpsc::unbounded_channel::<ServerMsg>();
    let mut ctl_rx = Some(ctl_rx);
    let mut frames = shared.frames.subscribe();
    // Per stream, so a client sees a gap only when that stream lost a frame.
    let mut next_frame_id = [0u32; MAX_STREAMS];
    // When this client last had a keyframe request honoured: [all streams, stream 0, …].
    let mut last_keyframe_request = [None::<std::time::Instant>; MAX_STREAMS + 1];
    let session_started = std::time::Instant::now();
    // Sent fragments, kept a moment for viewers that ask for lost ones again.
    let mut sent_frames = crate::retransmit::SentFrames::default();
    let nack_on = Arc::new(AtomicBool::new(false));

    // The page pings every 500 ms; a session that stops hearing from it is a page that's
    // gone (Safari can keep a dead page's connection alive), or one suspended in the
    // background, which reconnects when it's back.
    let mut last_heard = std::time::Instant::now();
    let mut quiet_check = tokio::time::interval(QUIET_CHECK);

    // Flow control (crate::flow): frames still in QUIC's datagram buffer hold capture
    // back, so a slow link gets fewer frames instead of a growing queue.
    let datagram_capacity = conn.quic_connection().datagram_send_buffer_space();
    // Each stream's last keyframe sent (its id): with `--send-queue auto`, while it's still
    // in the send buffer a request for another is ignored. On a slow link a keyframe takes
    // seconds to go, and a viewer tired of waiting asks again: each new one would queue
    // behind the last and make it useless, and none would ever arrive whole.
    let mut last_keyframe: [Option<u32>; MAX_STREAMS] = [None; MAX_STREAMS];
    let mut link = crate::flow::Link::default();
    let mut flow = crate::flow::Viewer::new();
    let mut flow_poll = tokio::time::interval(crate::flow::POLL);
    flow_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A viewer that acknowledges frames (it says so in hello; KIND_FRAME_ACK) gets its own
    // bitrate from them (rate::AckRate), as a cap on the shared encoders like a remote
    // viewer's; its once-a-second reports then don't drive the shared rate, from the start.
    // Older viewers stay on the reports. Its acks also say when frames are gone
    // (crate::flow).
    let acking = Arc::new(AtomicBool::new(false));
    let app_gate = Arc::new(AppGate::default());
    let mut ack_rate: Option<crate::rate::AckRate> = None;
    let mut last_cap = None;
    let cap = AckCap(ACK_CAP_KEYS + flow.id());
    let mut rate_tick = tokio::time::interval(crate::rate::ACK_TICK);
    rate_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let result: Result<()> = async {
        loop {
            tokio::select! {
                _ = flow_poll.tick(), if link.busy() => {
                    let now = std::time::Instant::now();
                    link.set_send_rate(conn.quic_connection().stats().path.cwnd, conn.rtt());
                    link.set_rtt(conn.rtt(), now);
                    link.drained(datagrams_queued(&conn, datagram_capacity), now);
                    // Paused: what's in flight says nothing about the link.
                    if !video_on.load(Ordering::Relaxed) {
                        link.forget();
                    }
                    flow.update(&mut link, now);
                }
                // Not before sign-in: someone not yet let in doesn't get to cap the shared encoders.
                _ = rate_tick.tick(), if authed.load(Ordering::Relaxed) && acking.load(Ordering::Relaxed) => {
                    let now = std::time::Instant::now();
                    // Said it acknowledges frames and doesn't: on its reports, like any viewer
                    // that doesn't, rather than a cap with nothing behind it. (Acknowledging
                    // after all brings it back.)
                    let silent = link.acks_silent(now);
                    if silent {
                        info!("{peer}: frames aren't being acknowledged: pacing video by reports");
                        link.stop_expecting_acks();
                        acking.store(false, Ordering::Relaxed);
                    }
                    // Nor is a paused viewer's cap about anything: it isn't sent anything, so
                    // nothing's learned about its link, and the others shouldn't wait on that.
                    if silent || !video_on.load(Ordering::Relaxed) {
                        if last_cap.take().is_some() {
                            set_remote_cap(cap.0, None);
                        }
                        continue;
                    }
                    let rate = ack_rate.get_or_insert_with(|| crate::rate::AckRate::new(shared.rate.lock().unwrap().max()));
                    let bps = rate.update(link.ack_sample(now), now);
                    link.set_pace(bps);
                    if last_cap != Some(bps) {
                        last_cap = Some(bps);
                        set_remote_cap(cap.0, Some(bps));
                    }
                }
                _ = quiet_check.tick() => {
                    if last_heard.elapsed() > QUIET_LIMIT {
                        bail!("viewer went quiet for {}s", QUIET_LIMIT.as_secs());
                    }
                    // Being there isn't being let in: a connection stays only while signing in.
                    if !authed.load(Ordering::Relaxed) {
                        let waited = session_started.elapsed();
                        if ctl_rx.is_some() && waited > HELLO_WAIT {
                            bail!("no control stream in {}s", HELLO_WAIT.as_secs());
                        }
                        if waited > SIGN_IN_LIMIT {
                            bail!("not signed in after {}s", SIGN_IN_LIMIT.as_secs());
                        }
                    }
                }
                frame = frames.recv() => {
                    let frame = match frame {
                        Ok(f) => f,
                        // Fell behind: skip the ids too, so the client sees the gap and
                        // requests a keyframe instead of decoding a delta against a frame it
                        // never got.
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            warn!("{peer}: dropped {n} frames");
                            for id in &mut next_frame_id {
                                *id = id.wrapping_add(n as u32);
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    };
                    if rtp_video {
                        continue;
                    }
                    let Some(next_id) = next_frame_id.get_mut(frame.stream as usize) else { continue };
                    if authed.load(Ordering::Relaxed) && video_on.load(Ordering::Relaxed) && app_gate.allows_video() {
                        let bit = 1u8 << (frame.stream as usize).min(7);
                        if keyed.load(Ordering::Relaxed) & bit == 0 {
                            // The first display first: others wait for its first picture, then
                            // their viewer asks for theirs.
                            if !frame.keyframe || !sized.settled() || (frame.stream != 0 && keyed.load(Ordering::Relaxed) & 1 == 0) {
                                *next_id = next_id.wrapping_add(1);
                                continue;
                            }
                            keyed.fetch_or(bit, Ordering::Relaxed);
                            info!("{peer}: first keyframe of stream {}: {} KB, {} ms after connecting", frame.stream, frame.data.len() / 1024, session_started.elapsed().as_millis());
                        }
                        let now = std::time::Instant::now();
                        if acking.load(Ordering::Relaxed) {
                            link.expect_acks();
                        }
                        link.set_send_rate(conn.quic_connection().stats().path.cwnd, conn.rtt());
                        link.drained(datagrams_queued(&conn, datagram_capacity), now);
                        let sent = nack_on.load(Ordering::Relaxed).then_some(&mut sent_frames);
                        let (id, bytes) = send_frame(&conn, &frame, next_id, sent)?;
                        if bytes > 0 {
                            link.sent(frame.stream, id, bytes, now);
                            if frame.keyframe && let Some(k) = last_keyframe.get_mut(frame.stream as usize) {
                                *k = Some(id);
                            }
                        }
                        flow.update(&mut link, now);
                    } else {
                        // Keep ids moving so a resumed client sees a gap and waits for a keyframe.
                        *next_id = next_id.wrapping_add(1);
                    }
                }
                changed = cursor.changed(), if local_cursor.load(Ordering::Relaxed) => {
                    // (The sender lives as long as the host.)
                    if changed.is_ok() && authed.load(Ordering::Relaxed) && video_on.load(Ordering::Relaxed) && app_gate.allows_video() {
                        let pos = *cursor.borrow_and_update();
                        let dgram = pos.datagram(driver);
                        link.other(dgram.len());
                        conn.send_datagram(dgram)?;
                    }
                }
                packet = audio.recv() => {
                    match packet {
                        Ok(p) if audio_tap.wants(&p) => {
                            link.other(p.len());
                            conn.send_datagram(p.as_slice())?;
                        }
                        Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    }
                }
                dgram = conn.receive_datagram() => {
                    let dgram = dgram?;
                    if crate::testmode::deaf() {
                        continue;
                    }
                    last_heard = std::time::Instant::now();
                    match dgram.first() {
                        Some(&KIND_PING) => {
                            if let Some(pong) = glass_proto::pong(&dgram, now_us()) {
                                link.other(pong.len());
                                conn.send_datagram(pong)?;
                            }
                        }
                        Some(&KIND_KEYFRAME_REQUEST) if authed.load(Ordering::Relaxed) => {
                            // Keyframes are big: on a lossy link, honouring every request
                            // makes the loss worse. One per stream per interval is enough.
                            let stream = dgram.get(1).copied();
                            let slot = stream.map_or(0, |s| (s as usize + 1).min(MAX_STREAMS));
                            let now = std::time::Instant::now();
                            link.drained(datagrams_queued(&conn, datagram_capacity), now);
                            let key_queued = |s: u8| {
                                last_keyframe.get(s as usize).copied().flatten().is_some_and(|id| link.still_queued(s, id))
                            };
                            if stream.map_or_else(|| (0..MAX_STREAMS as u8).any(key_queued), key_queued) {
                                continue;
                            }
                            if last_keyframe_request[slot].is_none_or(|t| now.duration_since(t) >= KEYFRAME_REQUEST_SPACING) {
                                last_keyframe_request[slot] = Some(now);
                                shared.video.request_keyframe(stream);
                            }
                        }
                        Some(&KIND_NACK) if authed.load(Ordering::Relaxed) => {
                            if let Some((stream, id, fragments)) = glass_proto::read_nack(&dgram) {
                                // `--send-queue auto`: a frame not all out of the send buffer yet
                                // isn't lost, it's queued; a copy would wait behind it and make
                                // the queue longer. The viewer asks again if it still needs it.
                                link.drained(datagrams_queued(&conn, datagram_capacity), std::time::Instant::now());
                                if link.still_queued(stream, id) {
                                    continue;
                                }
                                match sent_frames.again(stream, id, &fragments) {
                                    Some(dgrams) => {
                                        for d in dgrams {
                                            // The path may have shrunk since it was first sent: the
                                            // viewer gives up on it, and asks for a keyframe.
                                            link.other(d.len());
                                            if conn.send_datagram(d).is_err() {
                                                conn.send_datagram(glass_proto::nack(stream, id, &[]))?;
                                                break;
                                            }
                                        }
                                    }
                                    None => conn.send_datagram(glass_proto::nack(stream, id, &[]))?,
                                }
                            }
                        }
                        Some(&KIND_MIC) if mic_on.load(Ordering::Relaxed) => crate::mic::packet(&dgram),
                        Some(&glass_proto::KIND_FRAME_ACK) if authed.load(Ordering::Relaxed) => {
                            if let Some((stream, id, waited_us)) = glass_proto::read_frame_ack_waited(&dgram) {
                                if !acking.swap(true, Ordering::Relaxed) {
                                    info!("{peer}: frames acknowledged: pacing video by them");
                                }
                                let now = std::time::Instant::now();
                                link.acked_waited(stream, id, std::time::Duration::from_micros(waited_us), now);
                                flow.update(&mut link, now);
                            }
                        }
                        _ => {}
                    }
                }
                stream = conn.accept_bi() => {
                    let (send, recv) = stream?;
                    // One control stream per session; extra ones are ignored.
                    let Some(rx) = ctl_rx.take() else { continue };
                    let ctx = SessionCtx {
                        conn: conn.clone(),
                        shared: shared.clone(),
                        authed: authed.clone(),
                        audio: audio_tap.clone(),
                        video_on: video_on.clone(),
                        keyed: keyed.clone(),
                        sized: sized.clone(),
                        nack_on: nack_on.clone(),
                        ctl_tx: ctl_tx.clone(),
                        relayed: relayed.clone(),
                        perms: perms.clone(),
                        mic_on: mic_on.clone(),
                        local_cursor: local_cursor.clone(),
                        text_focus: text_focus.clone(),
                        driver,
                        acking: acking.clone(),
                        app: app_gate.clone(),
                    };
                    // The control stream is the session: without it the viewer is off the list,
                    // where nothing can disconnect it, so its video and input must end too.
                    let conn = conn.clone();
                    tokio::spawn(async move {
                        if let Err(e) = control(ctx, send, recv, rx).await {
                            info!("{peer}: control ended: {e:#}");
                        }
                        conn.close(0u32.into(), b"control stream ended");
                    });
                }
                stream = conn.accept_uni() => {
                    let stream = stream?;
                    let ctx = SessionCtx {
                        conn: conn.clone(),
                        shared: shared.clone(),
                        authed: authed.clone(),
                        audio: audio_tap.clone(),
                        video_on: video_on.clone(),
                        keyed: keyed.clone(),
                        sized: sized.clone(),
                        nack_on: nack_on.clone(),
                        ctl_tx: ctl_tx.clone(),
                        relayed: relayed.clone(),
                        perms: perms.clone(),
                        mic_on: mic_on.clone(),
                        local_cursor: local_cursor.clone(),
                        text_focus: text_focus.clone(),
                        driver,
                        acking: acking.clone(),
                        app: app_gate.clone(),
                    };
                    tokio::spawn(async move {
                        if let Err(e) = uni_stream(ctx, stream).await {
                            warn!("{peer}: stream failed: {e:#}");
                        }
                    });
                }
            }
        }
    }
    .await;
    // Ending here (gone quiet, an error) must end the whole session: the control stream's
    // task holds the connection, and with it this viewer's place in the list.
    conn.close(0u32.into(), b"session ended");
    info!("client disconnected: {peer}");
    result
}

#[derive(Clone)]
struct SessionCtx {
    conn: wtransport::Connection,
    shared: Arc<Shared>,
    authed: Arc<AtomicBool>,
    /// Which system audio it gets (off, PCM or Opus).
    audio: Arc<crate::opus_audio::AudioTap>,
    video_on: Arc<AtomicBool>,
    keyed: Arc<std::sync::atomic::AtomicU8>,
    sized: Arc<FirstSize>,
    /// The viewer asks for lost fragments again ("nack" in hello's codecs).
    nack_on: Arc<AtomicBool>,
    ctl_tx: mpsc::UnboundedSender<ServerMsg>,
    /// The real address of a WebRTC viewer (the connection itself is loopback).
    relayed: Option<crate::remote::Relay>,
    /// What it may do, set once signed in.
    perms: Arc<std::sync::OnceLock<control::Perms>>,
    mic_on: Arc<AtomicBool>,
    /// Draws the pointer itself (crate::cursor).
    local_cursor: Arc<AtomicBool>,
    /// Tells the viewer when a text field gets the keyboard (crate::text_focus).
    text_focus: Arc<crate::text_focus::Watch>,
    /// Who this session is when it moves the pointer (`crate::cursor::moved_by`).
    driver: u64,
    /// The viewer acknowledges frames: its bitrate comes from those, not its reports.
    acking: Arc<AtomicBool>,
    /// An app link's session: what of it is showing (`crate::app_session`).
    app: Arc<AppGate>,
}

/// An app link's session gets the app's picture and input to the app, and nothing until
/// the app is on its display.
#[derive(Default)]
struct AppGate {
    /// This session came in on an app link.
    only: AtomicBool,
    /// The app is what's streamed.
    showing: AtomicBool,
    /// The app's process (0 before it's open).
    pid: std::sync::atomic::AtomicI32,
    /// When it was last brought to the front for this viewer's input (ms since the session's
    /// start), so a burst of keys asks once.
    raised: std::sync::atomic::AtomicU64,
}

impl AppGate {
    fn allows_video(&self) -> bool {
        !self.only.load(Ordering::Relaxed) || self.showing.load(Ordering::Relaxed)
    }
}

/// Whether a new viewer's screen size has settled. Frames wait for it. It either says its size
/// (and frames wait until that's in force, or a restart's keyframe goes out at the old one), or
/// doesn't in time; once the viewer has said, the timer has no more say.
///
/// It also holds the screen's capture for the viewer, from when its size is settled: capture
/// then starts at that size, where starting at another and restarting held its first picture
/// back about a second.
#[derive(Default)]
struct FirstSize(std::sync::atomic::AtomicU8, std::sync::Mutex<Capture>);

#[derive(Default)]
enum Capture {
    #[default]
    NotYet,
    Held(#[allow(dead_code)] crate::media::CaptureHold),
    /// The session is over: nothing captures for it any more.
    Released,
}

impl FirstSize {
    /// Captures the screen for this viewer (once; not after it has left).
    fn capture(&self, video: &Arc<dyn VideoSource>) {
        let mut capture = self.1.lock().unwrap();
        if matches!(*capture, Capture::NotYet) {
            *capture = Capture::Held(crate::media::hold_capture(video.clone()));
        }
    }

    /// The viewer left.
    fn release(&self) {
        *self.1.lock().unwrap() = Capture::Released;
    }

    const WAITING: u8 = 0;
    const APPLYING: u8 = 1;
    const SETTLED: u8 = 2;

    /// Frames may go out.
    fn settled(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Self::SETTLED
    }

    /// The viewer's viewport came: true if it's the first, which is for this caller to apply.
    fn begin_first(&self) -> bool {
        self.0.compare_exchange(Self::WAITING, Self::APPLYING, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }

    /// The first viewport is in force.
    fn settle(&self) {
        self.0.store(Self::SETTLED, Ordering::Relaxed);
    }

    /// Waited long enough: true if the viewer hadn't said anything by then.
    fn give_up_waiting(&self) -> bool {
        self.0.compare_exchange(Self::WAITING, Self::SETTLED, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }
}

/// Bitrate-cap keys of viewers paced by frame acknowledgements, apart from the WebRTC
/// bridges' (which count up from 1).
const ACK_CAP_KEYS: u64 = 1 << 62;

/// A viewer's ack-driven cap, removed when its session ends.
struct AckCap(u64);

impl Drop for AckCap {
    fn drop(&mut self) {
        let had = REMOTE_CAPS.lock().unwrap().as_ref().is_some_and(|c| c.contains_key(&self.0));
        if had {
            set_remote_cap(self.0, None);
        }
    }
}

async fn control(
    ctx: SessionCtx,
    mut send: SendStream,
    mut recv: RecvStream,
    mut ctl_rx: mpsc::UnboundedReceiver<ServerMsg>,
) -> Result<()> {
    let shared = &ctx.shared;
    let Ok(hello) = tokio::time::timeout(HELLO_WAIT, control::read_json::<ClientMsg>(&mut recv)).await else {
        info!("{}: no hello in {}s", ctx.conn.remote_address(), HELLO_WAIT.as_secs());
        return Ok(());
    };
    let peer = ctx
        .relayed
        .as_ref()
        .map(|r| r.peer)
        .unwrap_or_else(|| ctx.conn.remote_address().ip().to_canonical());
    if !crate::settings::address_allowed(&crate::settings::load().allow_from, peer) {
        warn!("{peer}: rejected (not in allow-from)");
        let msg = "This computer only lets in viewers from certain networks, and this isn't one of them.".into();
        control::write_json(&mut send, &ServerMsg::Denied { msg, ended: true }).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctx.conn.close(1u32.into(), b"address not allowed");
        return Ok(());
    }
    if auth_blocked(shared, peer) {
        warn!("{peer}: rejected (too many failed sign-ins)");
        control::write_json(
            &mut send,
            &ServerMsg::Error {
                msg: "unauthorized".into(),
            },
        )
        .await?;
        // Let the message arrive before closing, so the client shows the token prompt.
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctx.conn.close(1u32.into(), b"too many attempts");
        return Ok(());
    }
    let hello_ok = matches!(hello, Ok(Some(ClientMsg::Hello { .. })));
    let (token, link, pass, hello_device, codecs, ua, hello_cursor, hello_acks, hello_ask, hello_grant) = match hello {
        Ok(Some(ClientMsg::Hello {
            token,
            link,
            pass,
            device,
            codecs,
            ua,
            cursor,
            acks,
            ask,
            grant,
        })) => (token, link, pass, device, codecs, ua, cursor, acks, ask, grant),
        _ => (None, None, None, None, Vec::new(), None, false, false, false, None),
    };
    let mut device = crate::viewers::clean_device(hello_device.as_deref());
    let remote = ctx.relayed.is_some();
    let refused = |device: &str, detail: &str| {
        crate::connlog::append(&crate::connlog::Entry {
            start: crate::access::now(),
            secs: 0,
            device: device.to_string(),
            how: "refused".into(),
            remote,
            peer: peer.to_string(),
            detail: detail.into(),
        });
    };
    let expected = control::load_or_create_token(&shared.token_file).unwrap_or_default();
    let access_file = crate::access::file_for(&shared.token_file);
    // An app link (or the pass one gave) is for that app alone, even on the owner's own
    // tailnet device: the owner opened it to get the app, not the whole computer.
    let app_credential = link
        .as_deref()
        .and_then(|l| crate::access::link_scope(&access_file, l))
        .or_else(|| pass.as_deref().and_then(|p| crate::access::check_pass(&access_file, p)).map(|v| v.scope))
        .is_some_and(|s| s.app.is_some());
    // Owner credentials first, so a tailnet device opening a link doesn't use it up.
    let mut auth = None;
    if !expected.is_empty()
        && token
            .as_deref()
            .is_some_and(|t| control::token_matches(t, &expected))
    {
        auth = Some(Auth::Token);
    }
    // Over WebRTC the address is public, never a tailnet device's.
    let mut tailnet_pending = false;
    // Test mode pretends every direct viewer is on the tailnet (loopback has no tailnet IP).
    // A relayed address stays excluded: over WebRTC it is public.
    if auth.is_none()
        && hello_ok
        && !app_credential
        && ctx.relayed.is_none()
        && (crate::testmode::enabled() || tailscale::is_tailscale_ip(peer))
    {
        let owner = shared.tailnet_owner.get_or_resolve(peer).await;
        // Nothing presented, and only while Tailscale may still be starting. A wrong token,
        // a link, `--test` (no owner to wait for), or a later connection is `unauthorized`.
        let retry = owner.is_none()
            && token.is_none()
            && link.is_none()
            && shared.tailnet_owner.retry_unknown();
        if let Some(login) = tailscale::identity(peer).await {
            if owner.as_deref() == Some(login.as_str()) {
                auth = Some(Auth::Tailnet);
            } else if let Some(scope) = crate::acl::tailnet_guest_scope(&login) {
                // Someone else on the tailnet: the access rules name them, or the owner lets the
                // whole tailnet in (tailnet-members).
                auth = Some(Auth::TailnetGuest { login, scope });
            } else if retry {
                tailnet_pending = true;
            }
        } else if retry {
            tailnet_pending = true;
        }
    }
    // A policy can turn guest links (or, in its own host, quick support) off: new links and
    // devices already let in by one are refused.
    let policy = crate::policy::load();
    // Quick support's helper, in its own host or on the running service (its link says so).
    let support_guest = crate::support::is_host()
        || link
            .as_deref()
            .and_then(|l| crate::access::link_scope(&access_file, l))
            .is_some_and(|s| s.support)
        || pass
            .as_deref()
            .and_then(|p| crate::access::check_pass(&access_file, p))
            .is_some_and(|v| v.scope.support);
    if auth.is_none()
        && !policy.allows(if support_guest { "support" } else { "links" })
        && (link.is_some()
            || pass
                .as_deref()
                .and_then(|p| crate::access::check_pass(&access_file, p))
                .is_some_and(|v| v.from_link))
    {
        refused(&device, "guest links are off by policy");
        let msg = "Guest links are turned off on this computer by its organization.".into();
        control::write_json(&mut send, &ServerMsg::Denied { msg, ended: false }).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctx.conn.close(1u32.into(), b"links off");
        return Ok(());
    }
    let mut renewed = None;
    if auth.is_none()
        && let Some(p) = &pass
        && let Some(valid) = crate::access::check_pass(&access_file, p)
    {
        // A device the person here let in keeps its pass by using it.
        renewed = crate::access::renew(&access_file, p);
        auth = Some(Auth::Guest {
            pass: p.clone(),
            expires: renewed.unwrap_or(valid.expires),
            new: false,
            scope: valid.scope,
            passkey: valid.passkey,
        });
    }
    let mut link_failed = false;
    if auth.is_none()
        && let Some(code) = &link
    {
        match crate::access::redeem_link(&access_file, code, &device, peer) {
            Ok(Some(g)) => {
                auth = Some(Auth::Guest {
                    pass: g.pass,
                    expires: g.expires,
                    new: true,
                    scope: g.scope,
                    passkey: None,
                })
            }
            Ok(None) => link_failed = true,
            Err(e) => warn!("{peer}: magic link check failed: {e:#}"),
        }
    }
    // A device on the same network, or on a VPN into it, with nothing to show, asking: the
    // person here decides, and a yes gives it a pass, like opening a link would. (Not at the
    // sign-in screen, where nobody is; not over WebRTC, where the address is public; not when
    // guests are off.)
    let mut asked_nearby = false;
    // A device with nothing to show but a secret, on a computer that pinned its owner's
    // passkey (`glass account add`): the viewer sends the owner to glassdesk.dev/computers,
    // the passkey signs a yes naming that secret's hash, and this computer checks it itself
    // (`actions`). A yes gives the device a pass, like opening a link would.
    if auth.is_none()
        && token.is_none()
        && link.is_none()
        && pass.is_none()
        && !crate::signin::active()
        && !tailnet_pending
        && let Some(secret) = hello_grant.as_deref()
        && crate::actions::opens()
        && let Ok(key) = crate::remote::HostKey::load_or_create()
    {
        control::write_json(&mut send, &ServerMsg::AccountPasskey { host: key.id() }).await?;
        let granted = if crate::actions::wait_grant(secret).await {
            crate::access::grant_standing_pass(&access_file, crate::access::MAX_GRANT, crate::access::Scope::default(), &device)
                .map_err(|e| warn!("{peer}: couldn't make a pass: {e:#}"))
                .ok()
        } else {
            None
        };
        let Some(g) = granted else {
            record_auth_failure(shared, peer);
            refused(&device, "no passkey confirmation");
            let msg = "Nobody confirmed with the passkey in time.".into();
            control::write_json(&mut send, &ServerMsg::Denied { msg, ended: false }).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            ctx.conn.close(1u32.into(), b"not allowed");
            return Ok(());
        };
        info!("{peer}: let in by the owner's passkey");
        asked_nearby = true;
        auth = Some(Auth::Guest { pass: g.pass, expires: g.expires, new: true, scope: g.scope, passkey: None });
    }
    if auth.is_none()
        && hello_ask
        && token.is_none()
        && link.is_none()
        && pass.is_none()
        && ctx.relayed.is_none()
        && !crate::signin::active()
        && !tailnet_pending
        && policy.allows("links")
    {
        match crate::nearby::may_ask(peer) {
            Ok((asking, from)) => {
                let msg = "Waiting for the person at this computer to let you in…".into();
                control::write_json(&mut send, &ServerMsg::Waiting { msg }).await?;
                let answer = crate::approval::ask(format!("{device} · {} ({peer})", from.describe())).await;
                drop(asking);
                let granted = match answer {
                    crate::approval::Answer::Allowed | crate::approval::Answer::ViewOnly => {
                        let scope = crate::access::Scope {
                            view_only: answer == crate::approval::Answer::ViewOnly,
                            files: answer == crate::approval::Answer::Allowed,
                            clipboard: answer == crate::approval::Answer::Allowed,
                            ..Default::default()
                        };
                        crate::access::grant_standing_pass(&access_file, crate::nearby::GRANT, scope, &device)
                            .map_err(|e| warn!("{peer}: couldn't make a pass: {e:#}"))
                            .ok()
                    }
                    _ => None,
                };
                let Some(g) = granted else {
                    if answer == crate::approval::Answer::Denied {
                        crate::nearby::denied(peer);
                    }
                    record_auth_failure(shared, peer);
                    refused(&device, if from == crate::nearby::From::Link { "not allowed (asked from this network)" } else { "not allowed (asked from another private network)" });
                    let msg = match answer {
                        crate::approval::Answer::Unanswered => "Nobody at this computer answered. Try again when someone's there.",
                        _ => "The person at this computer didn't let you in.",
                    }
                    .into();
                    control::write_json(&mut send, &ServerMsg::Denied { msg, ended: false }).await?;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    ctx.conn.close(1u32.into(), b"not allowed");
                    return Ok(());
                };
                info!("{peer}: let in by the person here ({})", from.describe());
                asked_nearby = true;
                auth = Some(Auth::Guest { pass: g.pass, expires: g.expires, new: true, scope: g.scope, passkey: None });
            }
            Err(why) => info!("{peer}: asked to be let in, but {why}"),
        }
    }
    let Some(auth) = auth else {
        // Tailscale still starting is not a bad token; the page reconnects.
        if tailnet_pending && !link_failed {
            info!("{peer}: tailscale isn't ready; reconnecting");
            tokio::time::sleep(Duration::from_millis(200)).await;
            ctx.conn.close(1u32.into(), b"tailscale unavailable");
            return Ok(());
        }
        record_auth_failure(shared, peer);
        warn!("{peer}: rejected (bad or missing token)");
        refused(&device, if link_failed { "used or expired link" } else { "no valid token" });
        if link_failed {
            let msg = "This link has expired or was already used. Ask for a new one.".into();
            control::write_json(&mut send, &ServerMsg::Error { msg }).await?;
        }
        control::write_json(
            &mut send,
            &ServerMsg::Error {
                msg: "unauthorized".into(),
            },
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctx.conn.close(1u32.into(), b"unauthorized");
        return Ok(());
    };
    if let Auth::Guest { pass, expires, new, .. } = &auth
        && (*new || renewed.is_some())
    {
        // Sent first, so the device keeps its pass even if a later step needs a retry.
        control::write_json(
            &mut send,
            &ServerMsg::Pass {
                pass: pass.clone(),
                expires: *expires,
                renewed: !*new,
            },
        )
        .await?;
    }
    // A link made with --passkey: the pass only works together with its passkey.
    if let Auth::Guest {
        pass,
        scope,
        passkey,
        ..
    } = &auth
        && scope.passkey
    {
        let ok = match passkey {
            Some(key) => {
                crate::passkey::verify(&mut send, &mut recv, &access_file, pass, key).await
            }
            None => {
                crate::passkey::register(&mut send, &mut recv, &access_file, pass, &device).await
            }
        };
        if !matches!(ok, Ok(true)) {
            if let Err(e) = &ok {
                warn!("{peer}: passkey: {e:#}");
            }
            record_auth_failure(shared, peer);
            refused(&device, "passkey check failed");
            // Denied, not an error: retrying on its own would only prompt again (and again).
            let msg = "This link needs a passkey, and it didn't check out. Try again, or ask for a new link.".into();
            control::write_json(&mut send, &ServerMsg::Denied { msg, ended: false }).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            ctx.conn.close(1u32.into(), b"passkey required");
            return Ok(());
        }
    }
    let mut perms = match &auth {
        Auth::Guest { scope, .. } | Auth::TailnetGuest { scope, .. } => control::Perms::guest(scope),
        _ => control::Perms::owner(),
    };
    // Files and the clipboard can be off for everyone, by policy.
    perms.files &= policy.allows("files");
    perms.clipboard &= policy.allows("clipboard");
    let terminal = crate::terminal::SUPPORTED && policy.allows("terminal");
    // The sign-in host runs as SYSTEM: its owner-only features would be the whole computer.
    // Everyone gets the screen and input there, and nothing else.
    let signin = crate::signin::active();
    let asked = !perms.owner;
    if signin {
        perms.owner = false;
        perms.files = false;
        perms.clipboard = false;
    }
    let terminal = terminal && !signin;
    let guest = !perms.owner;
    if matches!(auth, Auth::Tailnet | Auth::TailnetGuest { .. })
        && let Some(name) = tailscale::device_name(peer).await
    {
        device = format!("{name} ({device})");
    }
    let how = match &auth {
        Auth::Token => crate::viewers::How::Token,
        Auth::Tailnet | Auth::TailnetGuest { .. } => crate::viewers::How::Tailnet,
        Auth::Guest { .. } => crate::viewers::How::Guest,
    };
    let session_id = crate::viewers::next_id();
    let viewer = crate::viewers::Viewer {
        id: session_id,
        device: device.clone(),
        how,
        remote,
        peer,
        since: std::time::SystemTime::now(),
    };
    let scope_detail = match &auth {
        Auth::Guest { scope, .. } => scope.describe(),
        Auth::TailnetGuest { login, scope } => format!("{login}, {}", scope.describe()),
        _ => String::new(),
    };

    // Device posture: what this computer requires of devices, checked before asking anyone.
    if let Err(why) = crate::posture::check(peer, ctx.relayed.is_some(), ua.as_deref()).await {
        warn!("{peer}: refused by device posture: {why}");
        refused(&device, &format!("posture: {why}"));
        let msg = format!("Not allowed: {why}.");
        control::write_json(&mut send, &ServerMsg::Denied { msg, ended: false }).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        ctx.conn.close(1u32.into(), b"device posture");
        return Ok(());
    }

    // Ask before connecting: the person at the computer allows (or denies) this viewer.
    let settings = crate::settings::load();
    let scope_asks = matches!(&auth, Auth::Guest { scope, .. } | Auth::TailnetGuest { scope, .. } if scope.ask);
    // (Nobody is at the sign-in screen to ask.)
    // (Someone just let in from this network was asked about a moment ago.)
    if !signin && !asked_nearby && (settings.ask_everyone || (asked && (settings.ask_guests || scope_asks))) {
        let msg = "Waiting for the person at this computer to let you in…".into();
        control::write_json(&mut send, &ServerMsg::Waiting { msg }).await?;
        let mut who = viewer.describe();
        if let Some(cut) = who.rfind(" · ") {
            who.truncate(cut); // drop "· just now"
        }
        let answer = crate::approval::ask(who).await;
        if answer == crate::approval::Answer::ViewOnly {
            // Let in to watch: whatever the pass or token allowed, nothing more than seeing.
            perms = control::Perms { input: false, clipboard: false, files: false, owner: false };
        }
        if !answer.lets_in() {
            // A guest told no doesn't get to ask again with the same pass; and whoever isn't
            // the owner doesn't get to keep asking.
            let mut ended = false;
            if let (crate::approval::Answer::Denied, Auth::Guest { pass, .. }) = (answer, &auth) {
                match crate::access::revoke_pass(&access_file, pass) {
                    Ok(_) => ended = true,
                    Err(e) => warn!("{peer}: couldn't revoke a refused guest's pass: {e:#}"),
                }
            }
            if asked {
                record_auth_failure(shared, peer);
            }
            refused(&device, "not allowed");
            let msg = if ended {
                "The person at this computer didn't let you in. To try again, ask them for a new link."
            } else {
                "The person at this computer didn't let you in."
            }
            .into();
            control::write_json(&mut send, &ServerMsg::Denied { msg, ended }).await?;
            tokio::time::sleep(Duration::from_millis(200)).await;
            ctx.conn.close(1u32.into(), b"not allowed");
            return Ok(());
        }
    }

    // An app link: nothing but the app, from the first picture (none until it's showing).
    let app_bundle = match &auth {
        Auth::Guest { scope, .. } | Auth::TailnetGuest { scope, .. } => scope.app.clone(),
        _ => None,
    };
    let app_only = app_bundle.is_some();
    if app_only {
        ctx.app.only.store(true, Ordering::Relaxed);
        if let Some(r) = &ctx.relayed {
            crate::remote::bridge_watching(r.bridge, false);
        }
    }
    let _ = ctx.perms.set(perms);
    if hello_acks {
        ctx.acking.store(true, Ordering::Relaxed);
    }
    ctx.authed.store(true, Ordering::Relaxed);
    if let Some(r) = &ctx.relayed {
        crate::remote::bridge_authed(r.bridge);
    }
    // A viewer far away may be on a slow link: size the first keyframe for one.
    if ctx.relayed.is_none() && ctx.conn.rtt() > FAR_RTT {
        cautious_start();
    }
    match &auth {
        Auth::Token => info!("{peer}: authenticated via token"),
        Auth::Tailnet => info!("{peer}: authenticated via tailnet identity"),
        Auth::TailnetGuest { login, scope } => {
            info!("{peer}: authenticated via tailnet identity {login}, a guest ({})", scope.describe())
        }
        Auth::Guest {
            expires,
            new,
            scope,
            ..
        } => {
            let left = crate::access::describe(Duration::from_secs(
                expires.saturating_sub(crate::access::now()),
            ));
            let how = if *new { "magic link" } else { "guest pass" };
            info!("{peer}: authenticated via {how} ({left} left, {})", scope.describe());
        }
    }
    let _log = crate::connlog::Session {
        entry: crate::connlog::Entry {
            start: crate::access::now(),
            secs: 0,
            device: device.clone(),
            how: match how {
                crate::viewers::How::Token => "token",
                crate::viewers::How::Tailnet => "tailnet",
                crate::viewers::How::Guest => "guest",
            }
            .into(),
            remote,
            peer: peer.to_string(),
            detail: scope_detail,
        },
        started: std::time::Instant::now(),
    };
    // This viewer's resolution request lasts as long as the session.
    let viewport_id = session_id;
    struct ViewportGuard(u64, Arc<Shared>);
    impl Drop for ViewportGuard {
        fn drop(&mut self) {
            crate::resolution::set(self.0, None);
            crate::refresh::set(self.0, None);
            end_fit(self.0, self.1.clone());
            end_extend(self.0, self.1.clone());
            end_app(self.0, self.1.clone());
        }
    }
    let _viewport = ViewportGuard(viewport_id, ctx.shared.clone());
    // 60 fps until the viewer says its screen is faster.
    crate::refresh::set(viewport_id, Some(crate::refresh::DEFAULT));
    let _codec = crate::codec::joined(
        session_id,
        codecs.iter().any(|c| c == "hevc"),
        ctx.relayed.as_ref().is_some_and(|r| r.rtp_video),
    );
    let _sharp = crate::sharp::joined(session_id, codecs.iter().any(|c| c == "hevc-rext"));
    // System audio as Opus where the viewer decodes it (WebCodecs); PCM otherwise (Safari < 26).
    ctx.audio.set_opus(codecs.iter().any(|c| c == "opus"));
    ctx.nack_on.store(codecs.iter().any(|c| c == "nack"), Ordering::Relaxed);
    let mut sharp_on = false;
    let thumbs_busy = Arc::new(AtomicBool::new(false));
    let thumbs_sent = Arc::new(std::sync::Mutex::new(crate::thumbs::Sent::default()));
    // Sharp text's lossless pictures of a still screen. A <video> (RTP) viewer gets them only
    // if it can tell which picture a frame shows ("rtp-lossless": crate::rtp::stamp), and
    // each names the newest change its video was sent.
    let rtp_stamps = match &ctx.relayed {
        Some(r) if r.rtp_video => Some(crate::remote::bridge_stamps(r.bridge)),
        _ => None,
    };
    let lossless_reset = Arc::new(AtomicBool::new(false));
    let rtp_lossless = codecs.iter().any(|c| c == "rtp-lossless");
    if shared.video.supports_lossless()
        && let Some(stamps) = match rtp_stamps {
            None => Some(None),
            Some(Some(stamps)) if rtp_lossless => Some(Some(stamps)),
            Some(_) => None,
        }
    {
        let (conn, shared, reset) = (ctx.conn.clone(), shared.clone(), lossless_reset.clone());
        tokio::spawn(crate::lossless::run(
            conn,
            shared,
            move || crate::sharp::session_on(session_id),
            reset,
            stamps,
        ));
    }
    // Shown on the host (menu bar / notification) for as long as this session lasts.
    let _viewing = crate::viewers::joined(viewer, ctx.conn.clone());
    // The screen is captured only while someone is viewing (or recording), from when this
    // viewer's first size is settled (`FirstSize::capture`) until it leaves.
    struct Release(Arc<FirstSize>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.release();
        }
    }
    let _capture = Release(ctx.sized.clone());
    // Recording every session (glass config record on), or when an owner asks.
    let mut recording = if settings.record {
        match start_recording(&ctx, &device) {
            Ok(r) => Some(r),
            Err(e) => {
                warn!("{peer}: recording: {e:#}");
                None
            }
        }
    } else {
        None
    };
    // A guest is cut off when what let it in ends: its pass expires or is revoked (`glass link
    // --revoke`), or the access rules or the directory stop naming it, or name it for less.
    match &auth {
        Auth::Guest { pass, .. } => {
            let (pass, file) = (pass.clone(), access_file.clone());
            recheck_guest(ctx.conn.clone(), move || crate::access::pass_expiry(&file, &pass).is_some());
        }
        Auth::TailnetGuest { login, scope } => {
            let (login, scope) = (login.clone(), scope.clone());
            recheck_guest(ctx.conn.clone(), move || crate::acl::tailnet_guest_scope(&login).as_ref() == Some(&scope));
        }
        Auth::Token | Auth::Tailnet => {}
    }

    // An app link sees none of the displays.
    let displays = if app_only {
        Vec::new()
    } else {
        let shared = shared.clone();
        tokio::task::spawn_blocking(move || shared.video.displays())
            .await?
            .unwrap_or_default()
    };
    let app_info = match app_bundle.clone() {
        Some(b) => tokio::task::spawn_blocking(move || crate::app_session::info(&b)).await.ok(),
        None => None,
    };
    let features = control::Features {
        viewer_typing_v1: cfg!(windows),
        privacy: crate::privacy::supported() && !app_only,
        gamepad: crate::gamepad::supported(),
        mic: crate::mic::supported(),
        mic_install: perms.owner && !crate::mic::supported(),
        windows: shared.video.supports_windows() && !app_only,
        terminal,
        chats: terminal && perms.owner,
        restart: true,
        record: crate::recording::supported(),
        hevc: shared.video.supports_hevc(),
        // Forwarded ports are plain HTTP on the tailnet; there's no way to them over WebRTC.
        forward_ports: if perms.owner && ctx.relayed.is_none() {
            settings.forward_ports.clone()
        } else {
            Vec::new()
        },
        lossless: shared.video.supports_lossless()
            && !ctx.relayed.as_ref().is_some_and(|r| r.rtp_video),
        push: crate::push::public_key(),
        browse: perms.owner && perms.files,
        nack: true,
        extend: (cfg!(target_os = "macos") || crate::testmode::enabled()) && !app_only,
        extend_ack: true,
        fit: (cfg!(target_os = "macos") || crate::testmode::enabled() || linux_x11()) && !app_only,
        support: crate::support::is_host()
            || matches!(&auth, Auth::Guest { scope, .. } if scope.support),
        cursor: crate::cursor::active(),
        tunnels: terminal && perms.owner,
        resume: true,
        voice: perms.owner && crate::voice::supported(),
        camera: perms.owner && crate::camera::supported(),
    };
    // Someone other than the owner is in: worth a notification on the owner's devices.
    if !perms.owner {
        let mut who = crate::viewers::subscribe().borrow().iter().find(|v| v.id == session_id).map(|v| v.describe()).unwrap_or_else(|| device.clone());
        if let Some(cut) = who.rfind(" · ") {
            who.truncate(cut);
        }
        crate::push::activity("Someone joined", &who, &format!("joined-{session_id}"));
    }
    let welcome = ServerMsg::Welcome {
        displays,
        streams: if app_only { Vec::new() } else { shared.video.streams() },
        audio: crate::audio::SUPPORTED,
        host_os: if crate::testmode::enabled() {
            crate::testmode::host_os()
        } else {
            crate::platform::OS
        },
        guest,
        session: session_id,
        perms,
        features,
        name: settings.name.clone(),
        accent: settings.accent.clone(),
        computer: computer_name().to_owned(),
        codec: crate::codec::current(),
        app: app_info,
    };
    control::write_json(&mut send, &welcome).await?;
    // The first keyframe goes out at this viewer's size: it sends its viewport as soon as
    // it's welcome (a viewer that doesn't, or an old one, gets it after a moment). No frame
    // goes before that, so none can get to it ahead of its welcome.
    {
        let (keyed, sized, shared) = (ctx.keyed.clone(), ctx.sized.clone(), shared.clone());
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_VIEWPORT_WAIT).await;
            if sized.give_up_waiting() {
                sized.capture(&shared.video);
                if keyed.load(Ordering::Relaxed) == 0 {
                    shared.video.request_keyframe(None);
                }
            }
        });
    }
    let bps = shared.rate.lock().unwrap().target();
    control::write_json(&mut send, &ServerMsg::Bitrate { bps }).await?;
    if crate::privacy::active() {
        control::write_json(&mut send, &ServerMsg::Privacy { on: true }).await?;
    }
    if let Some(r) = &recording {
        let path = Some(r.path.display().to_string());
        control::write_json(&mut send, &ServerMsg::Recording { on: true, path }).await?;
    }
    // With its artwork (20 KB): after the first picture has had the link to itself.
    if !app_only
        && let Some(info) = crate::now_playing::current()
    {
        let tx = ctx.ctl_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(NOW_PLAYING_AFTER).await;
            let _ = tx.send(ServerMsg::NowPlaying { info });
        });
    }
    for msg in crate::computer::snapshot() {
        control::write_json(&mut send, &msg).await?;
    }
    if perms.owner
        && let Some(version) = crate::update::available()
    {
        control::write_json(
            &mut send,
            &ServerMsg::UpdateAvailable {
                current: crate::update::CURRENT,
                version,
            },
        )
        .await?;
    }

    // Until it says it draws the pointer itself, this viewer needs it in the video.
    let mut cursor_viewer = crate::cursor::Viewer::new(hello_cursor, ctx.local_cursor.clone());
    if ctx.local_cursor.load(Ordering::Relaxed)
        && let Some(shape) = crate::cursor::current_shape()
    {
        control::write_json(&mut send, &shape).await?;
    }
    let local_cursor = ctx.local_cursor.clone();
    let mut events = shared.events.subscribe();
    tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                msg = ctl_rx.recv() => match msg { Some(m) => m, None => break },
                msg = events.recv() => match msg {
                    Ok(m) => m,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            };
            // A link without clipboard access never sees the host's clipboard.
            if matches!(msg, ServerMsg::ClipboardFiles { .. }) && !(perms.clipboard && perms.files) {
                continue;
            }
            if matches!(msg, ServerMsg::Clipboard { .. }) && !perms.clipboard {
                continue;
            }
            // Pointer images only to viewers that draw it (they're up to 350 KB of JSON).
            if matches!(msg, ServerMsg::Cursor { .. }) && !local_cursor.load(Ordering::Relaxed) {
                continue;
            }
            if control::write_json(&mut send, &msg).await.is_err() {
                break;
            }
        }
    });

    let mut term = crate::terminal::Session::default();
    let mut tunnels = crate::tunnel::Tunnels::default();
    if perms.owner && terminal {
        crate::chats::follow(ctx.ctl_tx.clone());
    }
    // This viewer's microphone: let go of however the session ends.
    let mut mic = crate::mic::Session::new(ctx.mic_on.clone());
    let mut voice = crate::voice::Session::new(ctx.mic_on.clone(), device.clone());
    let mut camera = crate::camera::Session::new(device.clone());
    let refuse = |msg: &str| {
        let _ = ctx.ctl_tx.send(ServerMsg::Error { msg: msg.into() });
    };
    const OWNER_ONLY: &str = "Only this computer's owner can do that.";
    while let Some(buf) = control::read_frame(&mut recv).await? {
        // Skip what we don't understand (say, a newer client) rather than dropping the
        // whole control stream, which would silently break display switching and more.
        let msg = match serde_json::from_slice::<ClientMsg>(&buf) {
            Ok(msg) => msg,
            Err(e) => {
                warn!("{peer}: ignoring control message: {e}");
                continue;
            }
        };
        match msg {
            ClientMsg::Hello { .. } | ClientMsg::Passkey(_) => {}
            // An app link is the app alone: nothing that shows or reaches the rest.
            ClientMsg::SelectDisplay { .. }
            | ClientMsg::ShowAll
            | ClientMsg::SelectWindow { .. }
            | ClientMsg::ListWindows
            | ClientMsg::Thumbs
            | ClientMsg::Fit { .. }
            | ClientMsg::Extend { .. }
            | ClientMsg::Sas
            | ClientMsg::Media { .. }
            | ClientMsg::PickFiles
            | ClientMsg::Wake { .. }
            | ClientMsg::Agent { .. }
            | ClientMsg::AgentAnswer { .. }
            | ClientMsg::Record { .. }
            | ClientMsg::Privacy { .. }
            | ClientMsg::Restart { .. }
                if app_only =>
            {
                refuse("This link is for one app.")
            }
            ClientMsg::App { size } => match &app_bundle {
                Some(bundle) => app_start(&ctx, session_id, bundle, size).await?,
                _ => refuse("This isn't an app link."),
            },
            ClientMsg::LocalCursor { on } => {
                let was = ctx.local_cursor.load(Ordering::Relaxed);
                cursor_viewer.set(on);
                if !was
                    && ctx.local_cursor.load(Ordering::Relaxed)
                    && let Some(shape) = crate::cursor::current_shape()
                {
                    let _ = ctx.ctl_tx.send(shape);
                }
            }
            ClientMsg::SelectDisplay { id } => set_layout(&ctx, Layout::Single(Some(id))).await?,
            ClientMsg::ShowAll => set_layout(&ctx, Layout::All).await?,
            ClientMsg::Clipboard { .. } if !perms.clipboard => {
                warn!("{peer}: clipboard is off for this link; ignored")
            }
            ClientMsg::ClipboardImage { .. } if !perms.clipboard => {}
            ClientMsg::Clipboard { text, html, paste } => {
                match crate::clip::html_for_viewer(html) {
                    Some(html) => shared.clipboard.set(&crate::clip::Clip { text, html: Some(html), image: None }),
                    None => shared.clipboard.set_text(&text),
                }
                if paste && perms.input {
                    shared.injector.lock().unwrap().paste();
                }
            }
            ClientMsg::ClipboardFiles { .. } if !(perms.clipboard && perms.files) => {
                warn!("{peer}: pasting files needs both clipboard and files; ignored")
            }
            ClientMsg::ClipboardFiles { batch, count, paste } => {
                let (shared, ctl) = (shared.clone(), ctx.ctl_tx.clone());
                let paste = paste && perms.input;
                tokio::spawn(async move {
                    let wait = Duration::from_secs(60);
                    let Some(files) = files::clip_files::complete(&batch, count as usize, wait).await else {
                        let _ = ctl.send(ServerMsg::Error { msg: "The pasted files didn't all arrive.".into() });
                        return;
                    };
                    let n = files.len();
                    let clipboard = shared.clipboard.clone();
                    let set = tokio::task::spawn_blocking(move || {
                        let set = clipboard.set_files(&files);
                        files::clip_files::ours(clipboard.change_count());
                        set
                    })
                    .await
                    .unwrap_or(false);
                    if !set {
                        let _ = ctl.send(ServerMsg::Error { msg: "This computer can't hold files on its clipboard; they're in its temp folder.".into() });
                        return;
                    }
                    info!("{n} pasted file(s) on the clipboard");
                    if paste {
                        shared.injector.lock().unwrap().paste();
                    }
                });
            }
            ClientMsg::UploadStatus { .. } if !perms.files => refuse("Files are turned off for this link."),
            ClientMsg::UploadStatus { key, name, dir } => {
                let (tx, owner) = (ctx.ctl_tx.clone(), perms.owner);
                tokio::task::spawn_blocking(move || {
                    let have = files::upload_status(owner, &key, &name, dir.as_deref());
                    let _ = tx.send(ServerMsg::UploadStatus { key, have });
                });
            }
            ClientMsg::DownloadClipboardFiles if !(perms.clipboard && perms.files) => {
                refuse("Files and the clipboard are both needed to copy files from this computer.")
            }
            ClientMsg::DownloadClipboardFiles => {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    for path in files::clip_files::copied() {
                        let sent = if path.is_dir() { files::send_folder(&ctx.conn, &path).await } else { files::send(&ctx.conn, &path).await };
                        if let Err(e) = sent {
                            let _ = ctx.ctl_tx.send(ServerMsg::Error { msg: format!("send {}: {e:#}", path.display()) });
                        }
                    }
                });
            }
            ClientMsg::ClipboardImage { id } => {
                let (clipboard, conn) = (shared.clipboard.clone(), ctx.conn.clone());
                let ctl = ctx.ctl_tx.clone();
                tokio::spawn(async move {
                    let png = tokio::task::spawn_blocking(move || clipboard.image_png()).await.ok().flatten();
                    let result = match png {
                        Some(png) if png.len() <= crate::clip::MAX_IMAGE => crate::clip::send_image(&conn, &png, id).await,
                        Some(_) => Err(anyhow::anyhow!("The image on the clipboard is too big to send (over 8 MB).")),
                        None => Err(anyhow::anyhow!("There's no image on the clipboard any more.")),
                    };
                    if let Err(e) = result {
                        let _ = ctl.send(ServerMsg::Error { msg: format!("{e:#}") });
                    }
                });
            }
            ClientMsg::Video { on } => {
                ctx.video_on.store(on, Ordering::Relaxed);
                if let Some(r) = &ctx.relayed {
                    crate::remote::bridge_watching(r.bridge, on && ctx.app.allows_video());
                }
                if on {
                    if !crate::testmode::enabled() {
                        tokio::task::spawn_blocking(crate::platform::wake_displays);
                    }
                    shared.video.request_keyframe(None);
                }
                info!("{peer}: video {}", if on { "resumed" } else { "paused" });
            }
            ClientMsg::Update if guest => warn!("{peer}: guest asked to update the host; ignored"),
            ClientMsg::Update => {
                if crate::testmode::enabled() {
                    crate::testmode::record_update();
                } else if let Err(e) = crate::update::start_self_update() {
                    let _ = ctx.ctl_tx.send(ServerMsg::Error {
                        msg: format!("update: {e:#}"),
                    });
                }
            }
            ClientMsg::PushSubscribe { subscription } => {
                let (device, owner) = (device.clone(), perms.owner);
                let credential = match &auth {
                    Auth::Token => crate::push::Credential::Token(crate::grants::hash(&expected)),
                    Auth::Tailnet => crate::push::Credential::Tailnet,
                    Auth::TailnetGuest { login, .. } => crate::push::Credential::TailnetGuest(login.clone()),
                    Auth::Guest { pass, .. } => crate::push::Credential::Pass(crate::access::pass_id(pass)),
                };
                let reply = match tokio::task::spawn_blocking(move || crate::push::subscribe(subscription, &device, owner, credential)).await? {
                    Ok(key) => {
                        info!("{peer}: notifications on");
                        ServerMsg::Push { key: Some(key), owner }
                    }
                    Err(e) => {
                        refuse(&format!("Couldn't turn on notifications: {e:#}"));
                        ServerMsg::Push { key: None, owner }
                    }
                };
                let _ = ctx.ctl_tx.send(reply);
            }
            ClientMsg::PushUnsubscribe { endpoint } => {
                let _ = tokio::task::spawn_blocking(move || crate::push::remove(&endpoint)).await?;
                info!("{peer}: notifications off");
            }
            ClientMsg::PushSeen { endpoint } => {
                tokio::task::spawn_blocking(move || crate::push::seen(&endpoint));
            }
            ClientMsg::Refresh { hz } => {
                let fps = crate::refresh::snap(hz);
                info!("{peer}: screen refreshes at {hz:.0} Hz; asks for {fps} fps");
                crate::refresh::set(viewport_id, Some(fps));
            }
            ClientMsg::Fit { .. } if guest => {
                refuse("Only this computer's owner can change its display shape.")
            }
            ClientMsg::Fit { size } => fit(&ctx, viewport_id, size).await?,
            ClientMsg::Extend { .. } if guest => {
                refuse("Only this computer's owner can add a display.");
                let _ = ctx.ctl_tx.send(ServerMsg::Extended { on: false });
            }
            ClientMsg::Extend { size, hidpi } => {
                let up = extend(&ctx, viewport_id, size, hidpi).await?;
                if size.is_some() {
                    let _ = ctx.ctl_tx.send(ServerMsg::Extended { on: up });
                }
            }
            // Sharp text keeps this viewer at native size, whatever its screen.
            ClientMsg::Viewport { .. } if sharp_on => {}
            ClientMsg::LosslessReset => lossless_reset.store(true, Ordering::Relaxed),
            ClientMsg::Sharp { .. } if !perms.input => refuse("This link is view only."),
            ClientMsg::Sharp { on } => {
                sharp_on = on;
                if on {
                    // An empty request: every stream at full resolution.
                    crate::resolution::set(viewport_id, Some(Vec::new()));
                }
                // Turning it off: the viewer sends its viewport again.
                crate::sharp::set(session_id, on);
                info!("{peer}: sharp text {}", if on { "on" } else { "off" });
            }
            ClientMsg::Viewport { streams } => {
                let streams = streams
                    .into_iter()
                    .take(MAX_STREAMS)
                    .map(|s| s.map(|[w, h]| [w.min(16_384), h.min(16_384)]))
                    .collect();
                if ctx.sized.begin_first() {
                    info!("{peer}: first viewport {streams:?}");
                    // (Not forever: a capture that won't restart shouldn't cost it the picture.)
                    let applied = crate::resolution::set_now(viewport_id, streams);
                    if tokio::time::timeout(FIRST_SIZE_LIMIT, applied).await.is_err() {
                        warn!("{peer}: its first size is taking a while; going on");
                    }
                    // Frames may go out from here. A new size's restart has just made a
                    // keyframe, which they missed: ask for one in the size now in force.
                    ctx.sized.settle();
                    ctx.sized.capture(&shared.video);
                    shared.video.request_keyframe(None);
                } else {
                    crate::resolution::set(viewport_id, Some(streams));
                }
            }
            ClientMsg::Log { lines } => {
                if let Some(path) = CLIENT_LOG.get() {
                    let body = lines
                        .iter()
                        .take(LOG_LINES_MAX)
                        .map(|l| {
                            l.chars()
                                .take(LOG_LINE_MAX)
                                .collect::<String>()
                                .replace('\n', " ")
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    append_client_log(path.clone(), body).await;
                }
            }
            // A viewer that acknowledges frames has its own rate (rate::AckRate), so its
            // loss and latency no longer cut the shared one; how much it used still lets
            // that climb (it would otherwise stay wherever a cautious start left it).
            ClientMsg::NetStats(report) if ctx.acking.load(Ordering::Relaxed) => {
                apply_rate_report(shared, crate::rate::Report { dropped: 0, latency_ms: None, ..report });
            }
            ClientMsg::NetStats(report) => {
                apply_rate_report(shared, report);
            }
            ClientMsg::Audio { on } => {
                ctx.audio.set_on(on);
                info!("{peer}: audio {}", if on { "on" } else { "off" });
                #[cfg(windows)]
                if on && crate::platform::audio::unavailable().is_some() {
                    let _ = ctx.ctl_tx.send(ServerMsg::Notice {
                        msg: "No sound to share: this computer has no sound output right now.".into(),
                    });
                }
            }
            ClientMsg::FilesList { .. }
            | ClientMsg::FilesFetch { .. }
            | ClientMsg::FilesMkdir { .. }
            | ClientMsg::FilesRename { .. }
            | ClientMsg::FilesTrash { .. }
            | ClientMsg::FilesThumb { .. }
                if !(perms.owner && perms.files) =>
            {
                refuse("The file browser is for the computer's owner.")
            }
            ClientMsg::FilesList { path, hidden, req } => {
                let tx = ctx.ctl_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(files_listing(&path, hidden, req));
                });
            }
            ClientMsg::FilesFetch { path, offset } => {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    let result = match crate::browse::resolve(&crate::browse::root(), &path) {
                        Ok(p) if p.is_dir() => files::send_folder(&ctx.conn, &p).await,
                        Ok(p) => files::send_from(&ctx.conn, &p, offset, Some(path)).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = result {
                        let _ = ctx.ctl_tx.send(ServerMsg::Error { msg: format!("{e:#}") });
                    }
                });
            }
            ClientMsg::FilesMkdir { path, name } => {
                let tx = ctx.ctl_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let r = crate::browse::mkdir(&crate::browse::root(), &path, &name).map(|_| ());
                    files_changed(&tx, &path, r);
                });
            }
            ClientMsg::FilesRename { path, name } => {
                let tx = ctx.ctl_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let parent = parent_of(&path);
                    let r = crate::browse::rename(&crate::browse::root(), &path, &name).map(|_| ());
                    files_changed(&tx, &parent, r);
                });
            }
            ClientMsg::FilesTrash { path } => {
                let tx = ctx.ctl_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let parent = parent_of(&path);
                    let r = crate::browse::trash(&crate::browse::root(), &path);
                    if r.is_ok() {
                        info!("file browser: moved {path} to the Trash");
                    }
                    files_changed(&tx, &parent, r);
                });
            }
            ClientMsg::FilesThumb { path } => {
                let tx = ctx.ctl_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let data = crate::browse::thumbnail(&crate::browse::root(), &path).ok().flatten();
                    let _ = tx.send(ServerMsg::FilesThumb { path, data });
                });
            }
            ClientMsg::PickFiles if !perms.files => refuse("Files are turned off for this link."),
            ClientMsg::PickFiles => {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    match files::pick().await {
                        Ok(paths) => {
                            for path in paths {
                                if let Err(e) = files::send(&ctx.conn, &path).await {
                                    let _ = ctx.ctl_tx.send(ServerMsg::Error {
                                        msg: format!("send {}: {e:#}", path.display()),
                                    });
                                }
                            }
                        }
                        Err(e) => {
                            let _ = ctx.ctl_tx.send(ServerMsg::Error {
                                msg: format!("pick files: {e:#}"),
                            });
                        }
                    }
                });
            }
            ClientMsg::Chat { text } => {
                let text: String = text.trim().chars().take(CHAT_MAX).collect();
                if text.is_empty() {
                    continue;
                }
                info!("{peer}: chat ({} chars)", text.chars().count());
                crate::notify::notify(&format!("Message from {device}"), &text);
                remember_chat(&device, false, &text);
                crate::push::chat(&device, &text);
                let _ = shared.events.send(ServerMsg::Chat {
                    from: device.clone(),
                    sender: session_id,
                    text,
                });
            }
            ClientMsg::Restart { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Restart { glass } => {
                let result = if glass {
                    crate::power::restart_glass()
                } else {
                    crate::power::restart_computer()
                };
                if let Err(e) = result {
                    refuse(&format!("Couldn't restart: {e:#}"));
                }
            }
            ClientMsg::Wake { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Wake { dns } => match crate::wol::wake_target(&dns) {
                Ok(_) => {
                    let _ = ctx.ctl_tx.send(ServerMsg::Notice {
                        msg: format!("Sent a wake-up to {dns}. It can take a minute to come online."),
                    });
                }
                Err(e) => refuse(&format!("Couldn't wake {dns}: {e:#}")),
            },
            ClientMsg::Sas if !perms.input => refuse("This link is view only."),
            ClientMsg::Sas => {
                #[cfg(windows)]
                if !crate::platform::secure::send_sas() {
                    refuse("Ctrl+Alt+Del needs the Glass secure-desktop service. Install it with `glass service install`.");
                }
                #[cfg(not(windows))]
                refuse("Ctrl+Alt+Del is only available on Windows.");
            }
            ClientMsg::Agent { .. } | ClientMsg::AgentAnswer { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Agent { op } => crate::computer::control(&op),
            ClientMsg::AgentAnswer { id, ok, note } => {
                // A viewer on this computer itself: an agent on the screen could be clicking it.
                let local = crate::oauth::is_this_computer(ctx.conn.remote_address().ip());
                crate::computer::answer_from(id, crate::computer::Answer { ok, note }, local)
            }
            ClientMsg::Privacy { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Privacy { on } => {
                if let Err(e) = crate::privacy::set_forced(on) {
                    refuse(&format!("{e:#}"));
                }
            }
            ClientMsg::Thumbs => {
                // One at a time per viewer; a request while one is running is dropped.
                if !thumbs_busy.swap(true, Ordering::AcqRel) {
                    let shared = shared.clone();
                    let tx = ctx.ctl_tx.clone();
                    let busy = thumbs_busy.clone();
                    let sent = thumbs_sent.clone();
                    tokio::spawn(async move {
                        let pictures = tokio::task::spawn_blocking(move || {
                            let displays = shared.video.displays().unwrap_or_default();
                            displays
                                .iter()
                                .filter_map(|d| {
                                    let frame = shared.video.picture(d.id, crate::thumbs::MAX)?;
                                    Some((d.id, crate::thumbs::png(&frame).ok()?))
                                })
                                .collect::<Vec<_>>()
                        })
                        .await
                        .unwrap_or_default();
                        let thumbs = sent.lock().unwrap().changed(pictures);
                        let _ = tx.send(ServerMsg::Thumbs { thumbs });
                        busy.store(false, Ordering::Release);
                    });
                }
            }
            ClientMsg::ListWindows => {
                let shared = shared.clone();
                let tx = ctx.ctl_tx.clone();
                tokio::spawn(async move {
                    let (windows, icons) = tokio::task::spawn_blocking(move || {
                        let windows = shared.video.windows().unwrap_or_default();
                        let mut icons = std::collections::HashMap::new();
                        for b in windows.iter().filter_map(|w| w.bundle.as_deref()) {
                            if !icons.contains_key(b)
                                && let Some(icon) = crate::app_session::menu_icon(b)
                            {
                                icons.insert(b.to_string(), icon);
                            }
                        }
                        (windows, icons)
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx.send(ServerMsg::Windows { windows, icons });
                });
            }
            ClientMsg::SelectWindow { id } => set_layout(&ctx, Layout::Window(id)).await?,
            ClientMsg::Annotate { stroke } => {
                if stroke.to_string().len() <= ANNOTATION_MAX {
                    let _ = shared.events.send(ServerMsg::Annotate {
                        sender: session_id,
                        stroke,
                    });
                }
            }
            ClientMsg::AnnotateClear => {
                let _ = shared
                    .events
                    .send(ServerMsg::AnnotateClear { sender: session_id });
            }
            ClientMsg::Media { .. } if !perms.input => refuse("This link is view only."),
            ClientMsg::Media { action, position } => crate::now_playing::command(&action, position),
            ClientMsg::WatchTextFocus { on } => ctx.text_focus.set(on),
            ClientMsg::MicInstall if guest => refuse(OWNER_ONLY),
            ClientMsg::MicInstall => {
                let tx = ctx.ctl_tx.clone();
                tokio::spawn(async move {
                    // The password dialog shows on this computer's screen (seen in the stream).
                    let msg = match tokio::task::spawn_blocking(|| crate::mic::install(crate::mic::Ask::Dialog)).await {
                        Ok(Ok(m)) => ServerMsg::Notice { msg: m },
                        Ok(Err(e)) => ServerMsg::Error { msg: format!("Couldn't set up the microphone: {e:#}") },
                        Err(_) => return,
                    };
                    let _ = tx.send(msg);
                    // Tell this viewer as soon as it works (an installer can take a while).
                    for _ in 0..300 {
                        if tokio::task::spawn_blocking(crate::mic::supported).await.unwrap_or(false) {
                            let _ = tx.send(ServerMsg::MicReady);
                            return;
                        }
                        if tx.is_closed() {
                            return;
                        }
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                });
            }
            ClientMsg::Voice { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Voice { on } => {
                if let Err(e) = voice.set(on) {
                    refuse(&format!("{e:#}"));
                }
            }
            ClientMsg::Camera { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Camera { on } => {
                if let Err(e) = camera.set(on, ctx.ctl_tx.clone()) {
                    refuse(&format!("{e:#}"));
                }
            }
            // In a call the voice goes to the speakers, not a microphone.
            ClientMsg::Mic { .. } if voice.on() => {}
            ClientMsg::Mic { .. } if !perms.input => refuse("This link is view only."),
            ClientMsg::Mic { on } => {
                mic.set(on);
                info!("{peer}: microphone {}", if on { "on" } else { "off" });
            }
            ClientMsg::Term(_) if guest => refuse(OWNER_ONLY),
            ClientMsg::Term(_) if !terminal => refuse("The terminal is turned off on this computer by its organization."),
            ClientMsg::Term(msg) => {
                if let Err(e) = term.handle(msg, ctx.ctl_tx.clone()) {
                    refuse(&format!("{e:#}"));
                }
            }
            ClientMsg::Tunnel(_) if guest => refuse(OWNER_ONLY),
            ClientMsg::Tunnel(_) if !terminal => refuse("Tunnels are turned off on this computer by its organization."),
            ClientMsg::Tunnel(msg) => tunnels.handle(msg, ctx.ctl_tx.clone()),
            ClientMsg::Chats(_) if guest => refuse(OWNER_ONLY),
            ClientMsg::Chats(_) if !terminal => refuse("Agent chats are turned off on this computer by its organization."),
            ClientMsg::Chats(msg) => {
                // Checking a sign-in starts the agent for a moment: not on this loop.
                let tx = ctx.ctl_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = crate::chats::handle(msg, &tx).await {
                        let _ = tx.send(ServerMsg::Error { msg: format!("{e:#}") });
                    }
                });
            }
            ClientMsg::Record { .. } if guest => refuse(OWNER_ONLY),
            ClientMsg::Record { on } => {
                // (One that stopped by itself, on a full disk say, doesn't count.)
                if on && !recording.as_ref().is_some_and(|r| r.running()) {
                    match start_recording(&ctx, &device) {
                        Ok(r) => {
                            let path = Some(r.path.display().to_string());
                            recording = Some(r);
                            let _ = ctx.ctl_tx.send(ServerMsg::Recording { on: true, path });
                        }
                        Err(e) => refuse(&format!("Couldn't record: {e:#}")),
                    }
                } else if !on && let Some(r) = recording.take() {
                    let path = Some(r.path.display().to_string());
                    drop(r);
                    let _ = ctx.ctl_tx.send(ServerMsg::Recording { on: false, path });
                }
            }
        }
    }
    Ok(())
}

/// Starts a recording of what's streamed for a viewer, who's told if it stops by itself.
fn start_recording(ctx: &SessionCtx, device: &str) -> Result<crate::recording::Recording> {
    let tx = ctx.ctl_tx.clone();
    crate::recording::start(device, move |path, why| {
        let _ = tx.send(ServerMsg::Error { msg: format!("Recording stopped: {why}") });
        let _ = tx.send(ServerMsg::Recording { on: false, path: Some(path.display().to_string()) });
    })
}

/// Chat messages and drawings are capped (characters / serialized bytes).
const CHAT_MAX: usize = 2000;
const ANNOTATION_MAX: usize = 64 << 10;

/// A message from the person at the computer (`glass chat`, the menu bar) to every viewer;
/// returns how many sessions are listening.
pub fn host_chat(text: &str) -> Result<usize> {
    let shared = shared().ok_or_else(|| anyhow::anyhow!("the host isn't ready yet"))?;
    let text: String = text.trim().chars().take(CHAT_MAX).collect();
    anyhow::ensure!(!text.is_empty(), "nothing to send");
    let from = crate::settings::load()
        .name
        .unwrap_or_else(|| "This computer".into());
    let n = crate::viewers::subscribe().borrow().len();
    anyhow::ensure!(n > 0, "nobody is connected");
    remember_chat(&from, true, &text);
    crate::push::chat(&from, &text);
    let _ = shared.events.send(ServerMsg::Chat {
        from,
        sender: 0,
        text,
    });
    Ok(n)
}

/// A folder for the file browser, or why it can't be shown.
fn files_listing(path: &str, hidden: bool, req: Option<u32>) -> ServerMsg {
    match crate::browse::list(&crate::browse::root(), path, hidden) {
        Ok(l) => ServerMsg::Files { path: l.path, entries: l.entries, truncated: l.truncated, ticket: crate::browse::ticket(), error: None, req },
        Err(e) => ServerMsg::Files { path: path.into(), entries: Vec::new(), truncated: false, ticket: String::new(), error: Some(format!("{e:#}")), req },
    }
}

/// After a change in the file browser: the folder again, or the error.
fn files_changed(tx: &mpsc::UnboundedSender<ServerMsg>, folder: &str, result: Result<()>) {
    if let Err(e) = result {
        let _ = tx.send(ServerMsg::Error { msg: format!("{e:#}") });
    }
    let _ = tx.send(files_listing(folder, false, None));
}

fn parent_of(path: &str) -> String {
    path.trim_matches('/').rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()
}

/// One chat message, kept (in memory only) so the app can show the conversation.
#[derive(Clone, serde::Serialize)]
pub struct ChatLine {
    pub at: u64,
    pub from: String,
    /// Sent from this computer, not by a viewer.
    pub mine: bool,
    pub text: String,
}

const CHAT_KEEP: usize = 200;
static CHAT_LOG: Mutex<std::collections::VecDeque<ChatLine>> = Mutex::new(std::collections::VecDeque::new());

fn remember_chat(from: &str, mine: bool, text: &str) {
    let mut log = CHAT_LOG.lock().unwrap();
    if log.len() == CHAT_KEEP {
        log.pop_front();
    }
    log.push_back(ChatLine { at: crate::access::now(), from: from.into(), mine, text: text.into() });
}

/// The conversation so far, oldest first.
pub fn chat_log() -> Vec<ChatLine> {
    CHAT_LOG.lock().unwrap().iter().cloned().collect()
}

/// "Fit this device" (macOS): a virtual display in one viewer's shape, which the main
/// display mirrors while it lasts. One at a time; it ends with that viewer's session.
#[cfg(target_os = "macos")]
struct Fit {
    owner: u64,
    /// Held, not read: dropping it unmirrors and removes the display.
    _display: crate::platform::virtual_display::VirtualDisplay,
}

#[cfg(target_os = "macos")]
static FIT: Mutex<Option<Fit>> = Mutex::new(None);

/// One display being fitted or added at a time: `FIT` is empty while one is being replaced,
/// and two viewers at it together would each make a display, with one left to be dropped.
#[cfg(target_os = "macos")]
static DISPLAY_CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(target_os = "macos")]
async fn fit(ctx: &SessionCtx, session: u64, size: Option<[u32; 2]>) -> Result<()> {
    if crate::testmode::enabled() {
        crate::testmode::record_fit(size); // never reshape real displays in tests
        return Ok(());
    }
    let peer = ctx.conn.remote_address();
    let _one = DISPLAY_CHANGE.lock().await;
    // Put any current one back first (dropping it unmirrors and removes it).
    let old = FIT.lock().unwrap().take();
    // The display to reshape: the one this fit replaces mirrored, else the one being
    // watched (main when it's a window, every display, or a second display we added).
    let target = match old.as_ref().and_then(|f| f._display.replaced()) {
        Some(id) => Some(id),
        None => {
            let shared = ctx.shared.clone();
            tokio::task::spawn_blocking(move || {
                let streams = shared.video.streams();
                let [watching] = streams.as_slice() else { return None };
                let added = EXTENDED.lock().unwrap().iter().any(|(_, d)| d.id == watching.id);
                let physical = shared.video.displays().is_ok_and(|ds| ds.iter().any(|d| d.id == watching.id));
                (physical && !added).then_some(watching.id)
            })
            .await?
        }
    };
    // Gone since (a closed MacBook's stand-in display gets a new id), or the old fit's own
    // display (it stood in for one that went by itself): the main display.
    let old_id = old.as_ref().map(|f| f._display.id);
    let target = target.filter(|&id| Some(id) != old_id && crate::platform::virtual_display::is_online(id));
    let size = size.map(|[w, h]| [w & !3, h & !3]); // even points
    // A new size for the same viewer (it turned): resize the display it has, so the windows
    // on it stay there.
    let old = match (old, size) {
        (Some(mut fit), Some([w, h])) => {
            let (fit, resized) = tokio::task::spawn_blocking(move || {
                let resized = fit._display.resize(w, h);
                (fit, resized)
            })
            .await?;
            match resized {
                Ok(()) => {
                    let id = fit._display.id;
                    info!("{peer}: fit resized to {w}×{h} (virtual display {id})");
                    *FIT.lock().unwrap() = Some(Fit { owner: session, _display: fit._display });
                    fit_windows(id);
                    return set_layout(ctx, Layout::Single(Some(id))).await;
                }
                Err(e) => {
                    info!("{peer}: can't resize the fit in place ({e:#}); making a new one");
                    Some(fit)
                }
            }
        }
        (old, _) => old,
    };
    let had = old.is_some();
    if let Some(old) = old {
        tokio::task::spawn_blocking(move || drop(old)).await?;
    }
    // What the old fit stood in for may be back under a new id now.
    let target = target.filter(|&id| crate::platform::virtual_display::is_online(id));
    let Some([w, h]) = size else {
        if had {
            info!("{peer}: displays restored");
            set_layout(ctx, Layout::Single(target)).await?;
        }
        return Ok(());
    };
    let created = tokio::task::spawn_blocking(move || {
        // Retina: the viewer's pixels, at the size things look on it.
        let mut display = crate::platform::virtual_display::VirtualDisplay::create_scaled(w, h, true)?;
        display.replace(target.unwrap_or_else(|| objc2_core_graphics::CGMainDisplayID()))?;
        anyhow::Ok(display)
    })
    .await?;
    let display = match created {
        Ok(d) => d,
        Err(e) => {
            warn!("{peer}: fit {w}×{h} failed: {e:#}");
            let msg = format!("Couldn't fit this device: {e:#}");
            let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
            // The display it replaces is gone, and what was streaming it needs somewhere to go.
            // Even with no old fit: trying turned the target off and on, which can renumber it.
            let target = target.filter(|&id| crate::platform::virtual_display::is_online(id));
            set_layout(ctx, Layout::Single(target)).await?;
            return Ok(());
        }
    };
    let id = display.id;
    let [vw, vh] = [display.width, display.height];
    info!("{peer}: fitting the desktop to {vw}×{vh} for {w}×{h} (virtual display {id})");
    *FIT.lock().unwrap() = Some(Fit {
        owner: session,
        _display: display,
    });
    // Screen capture sees a new display a moment after it appears (seconds, when it took a
    // closed MacBook's stand-in's place).
    for _ in 0..60 {
        let shared = ctx.shared.clone();
        let listed = tokio::task::spawn_blocking(move || shared.video.displays())
            .await?
            .is_ok_and(|ds| ds.iter().any(|d| d.id == id));
        if listed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    fit_windows(id);
    set_layout(ctx, Layout::Single(Some(id))).await
}

/// Once a fitted display has its size: windows that don't fit on it any more shrink and
/// move onto it (in the background; asking every app can take a moment).
#[cfg(target_os = "macos")]
fn fit_windows(id: u32) {
    tokio::task::spawn_blocking(move || {
        // macOS moves windows off a display that changed a moment after it does.
        std::thread::sleep(Duration::from_millis(400));
        let b = objc2_core_graphics::CGDisplayBounds(id);
        let display = [b.origin.x, b.origin.y, b.size.width, b.size.height];
        // The menu bar is on the main display.
        let bar = if objc2_core_graphics::CGMainDisplayID() == id { MENU_BAR } else { 0.0 };
        let area = [display[0], display[1] + bar, display[2], display[3] - bar];
        let moved = crate::platform::ax::fit_windows(display, area);
        if moved > 0 {
            let [_, _, fw, fh] = area;
            info!("fit: {moved} windows resized or moved to fit {fw}×{fh}");
        }
    });
}

/// The menu bar's height, in points.
#[cfg(target_os = "macos")]
const MENU_BAR: f64 = 25.0;

/// Linux on X11: "Fit this device" resizes the screen ([`crate::platform::x11_fit`]).
fn linux_x11() -> bool {
    #[cfg(target_os = "linux")]
    return crate::platform::is_x11();
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(target_os = "linux")]
async fn fit(ctx: &SessionCtx, session: u64, size: Option<[u32; 2]>) -> Result<()> {
    use crate::platform::x11_fit;
    if crate::testmode::enabled() {
        crate::testmode::record_fit(size);
        return Ok(());
    }
    if !crate::platform::is_x11() {
        if size.is_some() {
            let msg = "Fitting the desktop to this device works on X11 and on a Mac for now.".into();
            let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
        }
        return Ok(());
    }
    let peer = ctx.conn.remote_address();
    let done = tokio::task::spawn_blocking(move || match size {
        Some([w, h]) => x11_fit::fit(session, w, h).map(Some),
        None => x11_fit::restore(Some(session)),
    })
    .await?;
    let (w, h) = match done {
        Ok(Some((w, h))) => {
            info!("{peer}: screen {}: {w}×{h}", if size.is_some() { "fitted" } else { "put back" });
            (usize::from(w), usize::from(h))
        }
        Ok(None) => return Ok(()),
        Err(e) => {
            info!("{peer}: can't fit the screen: {e:#}");
            let msg = format!("Can't fit this desktop to your screen: {e:#}");
            let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
            return Ok(());
        }
    };
    // Capture learns the new size from its next frame: wait for it (briefly), so the
    // layout viewers get says the new size, not the old one.
    let shared = ctx.shared.clone();
    tokio::task::spawn_blocking(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < until
            && !shared.video.streams().first().is_some_and(|d| (d.width, d.height) == (w, h))
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    })
    .await?;
    // Capture and input take the new size together.
    set_layout(ctx, Layout::Single(None)).await
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn fit(ctx: &SessionCtx, _session: u64, size: Option<[u32; 2]>) -> Result<()> {
    if crate::testmode::enabled() {
        crate::testmode::record_fit(size);
        return Ok(());
    }
    if size.is_some() {
        let msg = "Fitting the desktop to this device is only available on a Mac for now.".into();
        let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
    }
    Ok(())
}

/// "Use as a second display" (macOS): a virtual display beside the main one, extending the
/// desktop onto a viewer's screen. One per viewer; it ends with that viewer's session.
#[cfg(target_os = "macos")]
static EXTENDED: Mutex<Vec<(u64, crate::platform::virtual_display::VirtualDisplay)>> = Mutex::new(Vec::new());

async fn extend(ctx: &SessionCtx, session: u64, size: Option<[u32; 2]>, hidpi: bool) -> Result<bool> {
    if crate::testmode::enabled() {
        crate::testmode::record("extend", serde_json::json!({ "size": size, "hidpi": hidpi }));
        return Ok(size.is_some());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = session;
        if size.is_some() {
            let msg = "Using this device as a second display isn't available on Linux yet.".into();
            let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
        }
        Ok(false)
    }
    #[cfg(target_os = "macos")]
    {
        let peer = ctx.conn.remote_address();
        let _one = DISPLAY_CHANGE.lock().await;
        // This viewer's earlier one goes first (dropping it removes the display).
        let old: Vec<_> = {
            let mut list = EXTENDED.lock().unwrap();
            let (mine, rest): (Vec<_>, Vec<_>) = list.drain(..).partition(|(s, _)| *s == session);
            *list = rest;
            mine
        };
        let had = !old.is_empty();
        if had {
            tokio::task::spawn_blocking(move || drop(old)).await?;
        }
        let Some([w, h]) = size else {
            if had {
                info!("{peer}: second display removed");
                set_layout(ctx, Layout::Single(None)).await?;
            }
            return Ok(false);
        };
        // Even sizes (and even points, for Retina).
        let (w, h) = if hidpi { (w & !3, h & !3) } else { (w & !1, h & !1) };
        let created = tokio::task::spawn_blocking(move || {
            let display = crate::platform::virtual_display::VirtualDisplay::create_scaled(w, h, hidpi)?;
            display.place_right_of_main()?;
            anyhow::Ok(display)
        })
        .await?;
        let display = match created {
            Ok(d) => d,
            Err(e) => {
                warn!("{peer}: second display {w}×{h} failed: {e:#}");
                let msg = format!("Couldn't add a display: {e:#}");
                let _ = ctx.ctl_tx.send(ServerMsg::Error { msg });
                // Its earlier one is gone, and it may have been streaming that.
                if had {
                    set_layout(ctx, Layout::Single(None)).await?;
                }
                return Ok(false);
            }
        };
        let id = display.id;
        info!("{peer}: second display {w}×{h}{} (virtual display {id})", if hidpi { " Retina" } else { "" });
        EXTENDED.lock().unwrap().push((session, display));
        // Screen capture sees a new display a moment after it appears.
        for _ in 0..30 {
            let shared = ctx.shared.clone();
            let listed = tokio::task::spawn_blocking(move || shared.video.displays())
                .await?
                .is_ok_and(|ds| ds.iter().any(|d| d.id == id));
            if listed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        try_layout(ctx, Layout::Single(Some(id))).await
    }
}

/// When a session ends, the display it added goes too.
fn end_extend(session: u64, shared: Arc<Shared>) {
    #[cfg(target_os = "macos")]
    {
        let mine: Vec<_> = {
            let mut list = EXTENDED.lock().unwrap();
            let (mine, rest): (Vec<_>, Vec<_>) = list.drain(..).partition(|(s, _)| *s == session);
            *list = rest;
            mine
        };
        if mine.is_empty() {
            return;
        }
        tokio::task::spawn_blocking(move || {
            let gone: Vec<u32> = mine.iter().map(|(_, d)| d.id).collect();
            drop(mine);
            // Only move the others off it if it was what they were watching.
            let streaming_it = shared.video.streams().iter().any(|d| gone.contains(&d.id));
            if streaming_it {
                let _ = apply_layout(&shared, Layout::Single(None), None);
            }
            info!("second display removed (its viewer left)");
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (session, shared);
}

/// A streamed display that's gone for good goes back to the main display, so the picture
/// doesn't freeze waiting for an id that won't return: a closed MacBook's stand-in display
/// comes back under a new id whenever the displays change, and so does a Windows display
/// that went away (asleep, a virtual or remote display adapter) under a new device name.
/// A few seconds' grace, for one that's coming back.
#[cfg(any(target_os = "macos", windows))]
async fn watch_displays(shared: Arc<Shared>) {
    const GRACE: u32 = 3;
    let mut missing = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        // Fitting or adding a display changes them on purpose, and picks the layout after.
        #[cfg(target_os = "macos")]
        let Ok(_one) = DISPLAY_CHANGE.try_lock() else {
            missing = 0;
            continue;
        };
        let video = shared.clone();
        let gone = tokio::task::spawn_blocking(move || {
            let streams = video.video.streams();
            if streams.is_empty() {
                return Vec::new();
            }
            #[cfg(target_os = "macos")]
            let online = crate::platform::virtual_display::online_displays();
            #[cfg(windows)]
            let online: Vec<u32> = video.video.displays().unwrap_or_default().iter().map(|d| d.id).collect();
            let lost: Vec<u32> = streams.iter().map(|d| d.id).filter(|id| !online.contains(id)).collect();
            // A streamed window isn't a display.
            if lost.is_empty() || online.is_empty() {
                return Vec::new();
            }
            let windows = video.video.windows().unwrap_or_default();
            lost.into_iter().filter(|id| !windows.iter().any(|w| w.id == *id)).collect()
        })
        .await
        .unwrap_or_default();
        if gone.is_empty() {
            missing = 0;
            continue;
        }
        missing += 1;
        if missing < GRACE {
            continue;
        }
        missing = 0;
        info!("display {gone:?} is gone; back to the main display");
        let video = shared.clone();
        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || apply_layout(&video, Layout::Single(None), None)).await {
            warn!("back to the main display: {e:#}");
        }
    }
}

/// Removes every display Glass added, turning back on any it stood in for: before Glass
/// stops, so the displays are as they were.
#[cfg(target_os = "macos")]
pub fn restore_displays() {
    let fit = FIT.lock().unwrap_or_else(|e| e.into_inner()).take();
    let extended = std::mem::take(&mut *EXTENDED.lock().unwrap_or_else(|e| e.into_inner()));
    let app = APP.lock().unwrap_or_else(|e| e.into_inner()).take();
    if fit.is_some() || !extended.is_empty() || app.is_some() {
        info!("putting the displays back before stopping");
    }
    drop(fit);
    drop(extended);
    drop(app);
}

/// When a session ends, its "fit this device" display goes too.
fn end_fit(session: u64, shared: Arc<Shared>) {
    #[cfg(target_os = "macos")]
    {
        let mut fit = FIT.lock().unwrap();
        if fit.as_ref().is_some_and(|f| f.owner == session) {
            let old = fit.take();
            tokio::task::spawn_blocking(move || {
                drop(old);
                let _ = apply_layout(&shared, Layout::Single(None), None);
                info!("displays restored (the viewer who fitted them left)");
            });
        }
    }
    #[cfg(target_os = "linux")]
    if crate::platform::is_x11() && !crate::testmode::enabled() {
        tokio::task::spawn_blocking(move || match crate::platform::x11_fit::restore(Some(session)) {
            Ok(Some((w, h))) => {
                let _ = apply_layout(&shared, Layout::Single(None), None);
                info!("screen put back to {w}×{h} (the viewer who fitted it left)");
            }
            Ok(None) => {}
            Err(e) => warn!("can't put the screen back: {e:#}"),
        });
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (session, shared);
}

/// An app link's session (macOS): the app on a display of its own, streamed to one viewer.
/// One at a time (the computer has one pointer and one keyboard focus); a new one takes over.
#[cfg(target_os = "macos")]
struct AppRun {
    owner: u64,
    session: crate::app_session::Session,
    /// Tells `app_watch` it's still this one.
    generation: u64,
    ctl: mpsc::UnboundedSender<ServerMsg>,
    gate: Arc<AppGate>,
    /// What was streamed before, put back when it ends (for anyone else watching).
    before: Layout,
}

/// What's streamed now, as a layout to go back to.
#[cfg(target_os = "macos")]
fn current_layout(shared: &Shared) -> Layout {
    let streams = shared.video.streams();
    let displays = shared.video.displays().unwrap_or_default();
    match streams.as_slice() {
        [] => Layout::Single(None),
        [one] if displays.iter().any(|d| d.id == one.id) => Layout::Single(Some(one.id)),
        [one] => Layout::Window(one.id),
        _ => Layout::All,
    }
}

/// Back to `layout` when an app session ends, or the main display if that's gone.
#[cfg(target_os = "macos")]
fn restore_layout(shared: &Shared, layout: Layout) {
    if apply_layout(shared, layout, None).is_err() {
        let _ = apply_layout(shared, Layout::Single(None), None);
    }
}

#[cfg(target_os = "macos")]
static APP: Mutex<Option<AppRun>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static APP_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// An app link's viewer asks for its app, at its size (Retina pixels): the app opens on a
/// display of that shape and is all this viewer sees. Asked again when it turns.
async fn app_start(ctx: &SessionCtx, session: u64, bundle: &str, size: [u32; 2]) -> Result<()> {
    let say = |on: bool, msg: Option<String>| {
        let _ = ctx.ctl_tx.send(ServerMsg::AppState { on, msg });
    };
    if crate::testmode::enabled() {
        crate::testmode::record("app", serde_json::json!({ "bundle": bundle, "size": size }));
        say(false, Some("App links aren't simulated in test mode.".into()));
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (session, bundle, size);
        say(false, Some("App links work on a Mac for now.".into()));
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use crate::app_session::Session;
        let peer = ctx.conn.remote_address();
        let [w, h] = size;
        if !(640..=7680).contains(&w) || !(480..=4320).contains(&h) {
            say(false, Some(format!("This screen's size ({w}×{h}) is more than a display can be.")));
            return Ok(());
        }
        let _one = DISPLAY_CHANGE.lock().await;
        let name = crate::app_session::display_name(bundle);
        // The same viewer turned: the display takes the new shape, the app stays on it.
        let mine = {
            let mut app = APP.lock().unwrap();
            if app.as_ref().is_some_and(|r| r.owner == session) { app.take() } else { None }
        };
        if let Some(mut run) = mine {
            let (run, resized) = tokio::task::spawn_blocking(move || {
                let r = run.session.resize(w, h);
                (run, r)
            })
            .await?;
            match resized {
                Ok(()) => {
                    let layout = Layout::App { display: run.session.display.id, pid: run.session.pid, top: run.session.top };
                    info!("{peer}: {name} resized to {w}×{h}");
                    *APP.lock().unwrap() = Some(run);
                    try_layout(ctx, layout).await?;
                    return Ok(());
                }
                Err(e) => {
                    info!("{peer}: can't resize {name}'s display in place ({e:#}); making a new one");
                    tokio::task::spawn_blocking(move || drop(run)).await?;
                }
            }
        }
        // Someone else's app session ends: one pointer, one keyboard.
        let theirs = APP.lock().unwrap().take();
        let mut before = None;
        if let Some(run) = theirs {
            run.gate.showing.store(false, Ordering::Relaxed);
            let _ = run.ctl.send(ServerMsg::AppState { on: false, msg: Some("Another device opened an app here, so this one stopped.".into()) });
            before = Some(run.before);
            tokio::task::spawn_blocking(move || drop(run)).await?;
        }
        let before = match before {
            Some(b) => b,
            None => {
                let shared = ctx.shared.clone();
                tokio::task::spawn_blocking(move || current_layout(&shared)).await?
            }
        };
        ctx.app.showing.store(false, Ordering::Relaxed);
        let b = bundle.to_string();
        let started = tokio::task::spawn_blocking(move || Session::start(&b, w, h)).await?;
        let s = match started {
            Ok(s) => s,
            Err(e) => {
                warn!("{peer}: app {bundle}: {e:#}");
                say(false, Some(format!("Couldn't open {name}: {e:#}")));
                return Ok(());
            }
        };
        let (id, pid, top) = (s.display.id, s.pid, s.top);
        info!("{peer}: {name} (pid {pid}) on its own display {id}, {w}×{h} (menu bar {top} pt)");
        let generation = APP_GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
        ctx.app.pid.store(pid, Ordering::Relaxed);
        *APP.lock().unwrap() = Some(AppRun { owner: session, session: s, generation, ctl: ctx.ctl_tx.clone(), gate: ctx.app.clone(), before });
        // Screen capture sees a new display a moment after it appears.
        for _ in 0..30 {
            let shared = ctx.shared.clone();
            let listed = tokio::task::spawn_blocking(move || shared.video.displays())
                .await?
                .is_ok_and(|ds| ds.iter().any(|d| d.id == id));
            if listed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if try_layout(ctx, Layout::App { display: id, pid, top }).await? {
            app_showing(ctx, true);
            say(true, None);
            tokio::spawn(app_watch(ctx.shared.clone(), generation, id));
        } else {
            say(false, Some(format!("Couldn't show {name}.")));
        }
        Ok(())
    }
}

/// The app is (or isn't) what this viewer is sent.
fn app_showing(ctx: &SessionCtx, on: bool) {
    ctx.app.showing.store(on, Ordering::Relaxed);
    if let Some(r) = &ctx.relayed {
        crate::remote::bridge_watching(r.bridge, on && ctx.video_on.load(Ordering::Relaxed));
    }
    if on {
        ctx.shared.video.request_keyframe(None);
    }
}

/// While an app session lasts: its new windows go onto its display and fill it; when the
/// app quits, the session's display goes and the viewer is told. Its picture stops while
/// the owner shows something else.
#[cfg(target_os = "macos")]
async fn app_watch(shared: Arc<Shared>, generation: u64, display: u32) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let video = shared.clone();
        let streaming = tokio::task::spawn_blocking(move || video.video.streams().first().is_some_and(|d| d.id == display))
            .await
            .unwrap_or(false);
        let quit = tokio::task::spawn_blocking(move || {
            let mut app = APP.lock().unwrap();
            let Some(run) = app.as_mut().filter(|r| r.generation == generation) else { return Err(()) };
            run.gate.showing.store(streaming, Ordering::Relaxed);
            if crate::app_session::is_running(run.session.pid) {
                let moved = run.session.fill();
                if moved > 0 {
                    tracing::debug!("app: {moved} windows onto its display");
                }
                return Ok(None);
            }
            Ok(app.take())
        })
        .await
        .unwrap_or(Err(()));
        match quit {
            Err(()) => return,
            Ok(None) => {}
            Ok(Some(run)) => {
                let name = crate::app_session::display_name(&run.session.bundle);
                info!("app: {name} quit; its display goes");
                run.gate.showing.store(false, Ordering::Relaxed);
                let _ = run.ctl.send(ServerMsg::AppState { on: false, msg: Some(format!("{name} quit.")) });
                let video = shared.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let before = run.before;
                    drop(run);
                    restore_layout(&video, before);
                })
                .await;
                return;
            }
        }
    }
}

/// When a session ends, its app's display goes too (the app's windows go back to the
/// main display).
fn end_app(session: u64, shared: Arc<Shared>) {
    #[cfg(target_os = "macos")]
    {
        let mut app = APP.lock().unwrap();
        if let Some(run) = app.take_if(|r| r.owner == session) {
            tokio::task::spawn_blocking(move || {
                let before = run.before;
                drop(run);
                restore_layout(&shared, before);
                info!("app display removed (its viewer left)");
            });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (session, shared);
}

/// Bumped on every layout change, so a streamed window's watcher knows it's done.
static WINDOW_WATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One layout change at a time, so what's captured, what input maps to and what viewers were
/// told all end up describing the same one.
static LAYOUT: Mutex<()> = Mutex::new(());

/// Changes what's streamed, and all that goes with it. `Some`: done, with the new generation
/// of [`WINDOW_WATCH`]. `None`: `only_at` was given and the layout has changed since then, so
/// that change stands. Blocks on capture.
fn apply_layout(shared: &Shared, layout: Layout, only_at: Option<u64>) -> Result<Option<u64>> {
    let _one = LAYOUT.lock().unwrap_or_else(|e| e.into_inner());
    if only_at.is_some_and(|at| WINDOW_WATCH.load(Ordering::Relaxed) != at) {
        return Ok(None);
    }
    let streams = shared.video.set_layout(layout)?;
    let ids: Vec<u32> = streams.iter().map(|d| d.id).collect();
    info!("now streaming displays {ids:?}");
    {
        let mut injector = shared.injector.lock().unwrap();
        injector.set_displays(&ids);
        // A window: absolute coordinates on stream 0 land inside it.
        let rect = match (layout, streams.first()) {
            (Layout::Window(_) | Layout::App { .. }, Some(d)) => Some([d.x, d.y, d.points_width, d.points_height]),
            _ => None,
        };
        injector.set_window_rect(rect);
    }
    let generation = WINDOW_WATCH.fetch_add(1, Ordering::Relaxed) + 1;
    let displays = shared.video.displays().ok();
    let _ = shared.events.send(ServerMsg::Layout { streams, displays });
    Ok(Some(generation))
}

/// While a window is streamed: follow it when it moves (input mapping), and go back to the
/// main display when it closes.
async fn watch_window(shared: Arc<Shared>, id: u32, generation: u64) {
    let mut last = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if WINDOW_WATCH.load(Ordering::Relaxed) != generation {
            return;
        }
        let video = shared.clone();
        let Ok(Ok(windows)) = tokio::task::spawn_blocking(move || video.video.windows()).await
        else {
            continue;
        };
        if WINDOW_WATCH.load(Ordering::Relaxed) != generation {
            return;
        }
        match windows.iter().find(|w| w.id == id) {
            Some(w) => {
                let rect = [w.x, w.y, w.points_width, w.points_height];
                if last.is_some_and(|l| l != rect) {
                    shared.injector.lock().unwrap().set_window_rect(Some(rect));
                }
                last = Some(rect);
            }
            None => {
                info!("window {id} closed; back to the main display");
                let video = shared.clone();
                let result = tokio::task::spawn_blocking(move || apply_layout(&video, Layout::Single(None), Some(generation))).await;
                // Someone chose something else just then: nothing's left to come back from.
                if matches!(result, Ok(Ok(None))) {
                    return;
                }
                let msg = "The window you were viewing closed, so here's the main display.".into();
                let _ = shared.events.send(ServerMsg::Error { msg });
                return;
            }
        }
    }
}

async fn set_layout(ctx: &SessionCtx, layout: Layout) -> Result<()> {
    try_layout(ctx, layout).await.map(drop)
}

/// `set_layout`, saying whether the layout took (the viewer has been told if it didn't).
async fn try_layout(ctx: &SessionCtx, layout: Layout) -> Result<bool> {
    let worker = ctx.shared.clone();
    let peer = ctx.conn.remote_address();
    info!("{peer}: layout {layout:?}");
    let applied = tokio::task::spawn_blocking(move || apply_layout(&worker, layout, None));
    match applied.await? {
        Ok(generation) => {
            if let (Layout::Window(id), Some(generation)) = (layout, generation) {
                tokio::spawn(watch_window(ctx.shared.clone(), id, generation));
            }
            Ok(true)
        }
        Err(e) => {
            warn!("{peer}: switch display failed: {e:#}");
            let _ = ctx.ctl_tx.send(ServerMsg::Error {
                msg: format!("switch display: {e:#}"),
            });
            Ok(false)
        }
    }
}

/// Failed sign-ins allowed per address within `AUTH_WINDOW` before it's locked out.
/// How a session signed in.
enum Auth {
    Token,
    Tailnet,
    /// Someone else's tailnet device, let in by the access rules or `tailnet-members`.
    TailnetGuest {
        login: String,
        scope: crate::access::Scope,
    },
    /// Via a magic link: `new` when the link was opened just now (the pass is sent back).
    Guest {
        pass: String,
        expires: u64,
        new: bool,
        scope: crate::access::Scope,
        passkey: Option<crate::access::Passkey>,
    },
}

/// How often a guest session re-checks that what let it in still does.
const GUEST_RECHECK: Duration = Duration::from_secs(10);

/// Ends the session the first time `still` says what let it in no longer does.
fn recheck_guest(conn: wtransport::Connection, still: impl Fn() -> bool + Send + 'static) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = conn.closed() => return,
                _ = tokio::time::sleep(GUEST_RECHECK) => {}
            }
            if !still() {
                info!("{}: guest access ended", conn.remote_address());
                conn.close(1u32.into(), b"access ended");
                return;
            }
        }
    });
}

/// A client's keyframe requests are honoured at most this often (per stream).
const KEYFRAME_REQUEST_SPACING: Duration = Duration::from_millis(500);
/// A session that hasn't heard from its page for this long is ended.
const QUIET_LIMIT: Duration = Duration::from_secs(15);
const QUIET_CHECK: Duration = Duration::from_secs(3);

const AUTH_MAX_FAILURES: u32 = 10;
const AUTH_WINDOW: Duration = Duration::from_secs(600);

fn auth_blocked(shared: &Shared, peer: std::net::IpAddr) -> bool {
    let mut failures = shared.auth_failures.lock().unwrap();
    failures.retain(|_, (_, since)| since.elapsed() < AUTH_WINDOW);
    failures
        .get(&peer)
        .is_some_and(|(n, _)| *n >= AUTH_MAX_FAILURES)
}

fn record_auth_failure(shared: &Shared, peer: std::net::IpAddr) {
    let mut failures = shared.auth_failures.lock().unwrap();
    let entry = failures
        .entry(peer)
        .or_insert((0, std::time::Instant::now()));
    entry.0 += 1;
}

/// How long a stream opened before sign-in finishes waits for it. Covers the person at the
/// computer answering "let them in?" and a passkey, not just a tailnet whois:
/// a viewer's input stream opens right after hello, and dropping it after a shorter wait
/// left an approved viewer seeing the screen with no mouse or keyboard.
const AUTH_WAIT: Duration = SIGN_IN_LIMIT;

/// A connection that hasn't said hello by now isn't a viewer's: its page says it right away.
const HELLO_WAIT: Duration = Duration::from_secs(15);
/// The longest sign-in can take: a passkey (`passkey::ANSWER_TIMEOUT`, each way) and the person
/// at the computer answering (`approval::TIMEOUT`), with room for a whois and a posture check.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(300);

/// Types text a viewer sent (IME, emoji, accented letters), in order with its keys: the
/// next event isn't read until it's typed. Hosts without a text path press US keys for
/// what they can.
async fn type_viewer_text(ctx: &SessionCtx, text: String) {
    let shared = ctx.shared.clone();
    // Typing paces itself (apps drop bursts), so not on the async runtime.
    let _ = tokio::task::spawn_blocking(move || {
        let mut injector = shared.injector.lock().unwrap();
        if injector.type_text(&text) {
            return;
        }
        let (events, missing) = crate::keys::text_key_events(&text);
        for ev in events {
            injector.handle(ev);
        }
        if missing > 0 {
            tracing::debug!("input: {missing} characters have no key on this computer; not typed");
        }
    })
    .await;
}

/// Whether an app link's input goes to the app: nothing until it's showing, and no keys
/// that would take the keyboard elsewhere. Brings the app to the front for a click or a key.
fn app_input(ctx: &SessionCtx, ev: &InputEvent, held: &std::collections::HashSet<u16>, withheld: &mut std::collections::HashSet<u16>) -> bool {
    // macOS virtual keycodes.
    const CMD: [u16; 2] = [0x37, 0x36];
    const CTRL: [u16; 2] = [0x3B, 0x3E];
    const OPTION: [u16; 2] = [0x3A, 0x3D];
    const TAB: u16 = 0x30;
    const SPACE: u16 = 0x31;
    const ESC: u16 = 0x35;
    const ARROWS: [u16; 4] = [0x7B, 0x7C, 0x7D, 0x7E];
    // Mission Control, Launchpad, Show Desktop and the like.
    const SYSTEM_FN: [u16; 4] = [0xA0, 0x83, 0x67, 0x6F];
    if let InputEvent::KeyUp { keycode } = ev
        && withheld.remove(keycode)
    {
        return false;
    }
    if !ctx.app.showing.load(Ordering::Relaxed) {
        // Releases still go, so nothing stays held down.
        return matches!(ev, InputEvent::KeyUp { .. } | InputEvent::MouseUp { .. });
    }
    if let InputEvent::KeyDown { keycode } = *ev {
        let down = |set: &[u16]| set.iter().any(|k| held.contains(k));
        let leaves = (down(&CMD) && (keycode == TAB || keycode == SPACE || (down(&OPTION) && keycode == ESC)))
            || (down(&CTRL) && (keycode == SPACE || ARROWS.contains(&keycode)))
            || SYSTEM_FN.contains(&keycode);
        if leaves {
            withheld.insert(keycode);
            return false;
        }
    }
    #[cfg(target_os = "macos")]
    if matches!(ev, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. }) {
        let now = ctx.app.raised.load(Ordering::Relaxed);
        let ms = crate::access::now() * 1000;
        if ms.saturating_sub(now) > 500 {
            ctx.app.raised.store(ms, Ordering::Relaxed);
            let pid = ctx.app.pid.load(Ordering::Relaxed);
            if pid > 0 {
                crate::app_session::activate(pid);
            }
        }
    }
    true
}

/// Input streams open right now, across viewers.
static INPUT_STREAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

async fn uni_stream(ctx: SessionCtx, mut stream: RecvStream) -> Result<()> {
    let mut tag = [0u8; 1];
    stream.read_exact(&mut tag).await?;
    // Streams opened right after hello can arrive while auth is still in progress
    // (a tailnet whois takes tens of ms); wait for it rather than dropping them.
    // (On its permissions, not `authed`: those are what's about to be read, and once they
    // can be seen they're there.)
    let signed_in = async {
        while ctx.perms.get().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        waited = tokio::time::timeout(AUTH_WAIT, signed_in) => {
            if waited.is_err() {
                return Ok(());
            }
        }
        // Turned away or gone: stop waiting now, not at the deadline.
        _ = ctx.conn.closed() => return Ok(()),
    }
    let perms = ctx.perms.get().copied().unwrap_or(control::Perms {
        input: false,
        clipboard: false,
        files: false,
        owner: false,
    });
    match tag[0] {
        STREAM_INPUT => {
            info!("{}: input stream open", ctx.conn.remote_address());
            // (A view-only link's input goes nowhere, so it holds nothing down.)
            if perms.input {
                INPUT_STREAMS.fetch_add(1, Ordering::Relaxed);
            }
            let mut buf = [0u8; INPUT_EVENT_LEN];
            let mut events = 0u64;
            // What this viewer is holding down, to let go of when it leaves.
            let mut keys = std::collections::HashSet::new();
            // An app link's keys that would leave the app (Cmd-Tab, Spotlight…), dropped
            // with their releases.
            let mut withheld = std::collections::HashSet::new();
            let mut buttons = std::collections::HashSet::new();
            // Text from an IME or a phone keyboard, put back together from its chunks.
            let mut text = glass_proto::TextReader::default();
            while stream.read_exact(&mut buf).await.is_ok() {
                // A view-only link's input is read and dropped.
                if !perms.input {
                    continue;
                }
                match InputEvent::read(&buf) {
                    Some(ev @ InputEvent::Gamepad { .. }) if !crate::testmode::enabled() => {
                        crate::gamepad::handle(ctx.driver, ev)
                    }
                    Some(ev) if ctx.app.only.load(Ordering::Relaxed) && !app_input(&ctx, &ev, &keys, &mut withheld) => continue,
                    Some(ev @ InputEvent::Text { .. }) => {
                        if let Some(text) = text.push(&ev) {
                            crate::computer::human_input();
                            type_viewer_text(&ctx, text).await;
                        }
                    }
                    Some(ev) => {
                        // A person clicking, typing or scrolling: agents wait for them.
                        if matches!(ev, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. } | InputEvent::Scroll { .. }) {
                            crate::computer::human_input();
                        }
                        if matches!(ev, InputEvent::MouseMove { .. } | InputEvent::MouseMoveBy { .. }) {
                            crate::cursor::moved_by(ctx.driver);
                        }
                        match ev {
                            InputEvent::KeyDown { keycode } => _ = keys.insert(keycode),
                            InputEvent::KeyUp { keycode } => _ = keys.remove(&keycode),
                            InputEvent::MouseDown { button } => _ = buttons.insert(button),
                            InputEvent::MouseUp { button } => _ = buttons.remove(&button),
                            _ => {}
                        }
                        // Apps move the focus on the press (most) or the release (some): look after both.
                        let moves_focus = matches!(ev, InputEvent::MouseDown { .. } | InputEvent::MouseUp { .. } | InputEvent::KeyDown { .. } | InputEvent::KeyUp { .. });
                        ctx.shared.injector.lock().unwrap().handle(ev);
                        if moves_focus {
                            ctx.text_focus.poke(&ctx.ctl_tx);
                        }
                    }
                    None => continue,
                }
                events += 1;
            }
            {
                let mut injector = ctx.shared.injector.lock().unwrap();
                for keycode in keys {
                    injector.handle(InputEvent::KeyUp { keycode });
                }
                for button in buttons {
                    injector.handle(InputEvent::MouseUp { button });
                }
                // The last one giving input: anything else still held. (Not sooner: another
                // viewer may be holding Shift right now.)
                if perms.input && INPUT_STREAMS.fetch_sub(1, Ordering::Relaxed) == 1 {
                    injector.release_all();
                }
            }
            crate::gamepad::release(ctx.driver);
            info!(
                "{}: input stream closed after {events} events",
                ctx.conn.remote_address()
            );
        }
        STREAM_CLIPBOARD if !perms.clipboard => {
            warn!("{}: clipboard is off for this link; ignored", ctx.conn.remote_address());
        }
        STREAM_CLIPBOARD => {
            let (clip, paste) = crate::clip::receive(&mut stream).await?;
            info!(
                "{}: clipboard with an image ({} bytes){}",
                ctx.conn.remote_address(),
                clip.image.as_ref().map_or(0, Vec::len),
                if paste { ", pasting" } else { "" }
            );
            let clipboard = ctx.shared.clipboard.clone();
            tokio::task::spawn_blocking(move || clipboard.set(&clip)).await?;
            if paste && perms.input {
                ctx.shared.injector.lock().unwrap().paste();
            }
        }
        STREAM_FILE if !perms.files => {
            let _ = ctx.ctl_tx.send(ServerMsg::Error {
                msg: "Files are turned off for this link.".into(),
            });
        }
        STREAM_FILE => {
            let (name, path) = files::receive(&mut stream, perms.owner).await?;
            if files::clip_files::holds(&path) {
                return Ok(()); // on its way to the clipboard (ClipboardFiles)
            }
            let _ = ctx.ctl_tx.send(ServerMsg::FileSaved {
                name,
                path: path.display().to_string(),
            });
        }
        other => warn!("unknown stream type {other:#x}"),
    }
    Ok(())
}

/// Frame ids are per session so the client sees a gap only when this session lost a frame.
/// Returns the frame's id and the bytes sent (0 if test mode dropped it).
fn send_frame(
    conn: &wtransport::Connection,
    frame: &EncodedFrame,
    next_id: &mut u32,
    sent: Option<&mut crate::retransmit::SentFrames>,
) -> Result<(u32, usize)> {
    let max = conn.max_datagram_size().unwrap_or(1200);
    let id = *next_id;
    *next_id = next_id.wrapping_add(1);
    // Test-mode fault injection: a dropped frame leaves a gap in the ids.
    if crate::testmode::take_drop() {
        return Ok((id, 0));
    }
    let flags = if frame.keyframe {
        glass_proto::FLAG_KEYFRAME
    } else {
        0
    } | if frame.hevc { glass_proto::FLAG_HEVC } else { 0 }
        | if frame.refresh {
            glass_proto::FLAG_REFRESH
        } else {
            0
        };
    let mut dgrams = glass_proto::fragment_with_flags(
        &frame.data,
        frame.stream,
        id,
        flags,
        frame.capture_us,
        max,
    );
    if crate::testmode::take_corrupt()
        && let Some(last) = dgrams.last_mut()
        && let Some(byte) = last.last_mut()
    {
        *byte ^= 0xff;
    }
    let mut bytes = 0;
    for dgram in &dgrams {
        bytes += dgram.len();
        conn.send_datagram(dgram.as_slice())?;
    }
    if let Some(sent) = sent {
        sent.remember(frame.stream, id, dgrams);
    }
    Ok((id, bytes))
}

/// Bytes waiting in a session's datagram send buffer (`capacity`: its space when empty).
fn datagrams_queued(conn: &wtransport::Connection, capacity: usize) -> usize {
    capacity.saturating_sub(conn.quic_connection().datagram_send_buffer_space())
}

#[derive(serde::Serialize, Clone)]
struct MachineEntry {
    #[serde(flatten)]
    machine: tailscale::Machine,
    /// Glass answered on this machine (so the client can connect to it).
    glass: bool,
    /// Its WebTransport port, from its /config.json.
    wt_port: Option<u16>,
    /// Its MAC addresses, from /config.json now or remembered from before (Wake-on-LAN).
    macs: Vec<String>,
}

type MachinesCache = Arc<tokio::sync::Mutex<Option<(std::time::Instant, Vec<MachineEntry>)>>>;
const MACHINES_TTL: Duration = Duration::from_secs(15);

/// Your tailnet devices and which of them run Glass, for the client's machine switcher.
/// The web app's manifest, with a shortcut to each other machine running Glass (long-press
/// the app icon: "Mac Studio").
async fn manifest(web_dir: PathBuf, cache: MachinesCache, port: u16, wt_port: u16) -> axum::response::Response {
    use axum::response::IntoResponse;
    let Ok(mut m) = tokio::fs::read(web_dir.join("manifest.webmanifest"))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|b| Ok(serde_json::from_slice::<serde_json::Value>(&b)?))
    else {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    };
    // Don't hold the manifest up on probing the tailnet.
    let list = tokio::time::timeout(Duration::from_secs(3), machines(cache, port, wt_port)).await;
    if let (Ok(Json(list)), Some(shortcuts)) = (list, m["shortcuts"].as_array_mut()) {
        let others = list["machines"].as_array().cloned().unwrap_or_default();
        for o in others.iter().filter(|o| o["glass"] == true && o["self"] != true).take(4) {
            let dns = o["dns"].as_str().unwrap_or_default();
            let id = match o["wt_port"].as_u64() {
                Some(p) if p != wt_port as u64 => format!("{dns}:{p}"),
                _ => dns.to_string(),
            };
            shortcuts.push(serde_json::json!({
                "name": o["name"],
                "url": format!("./?machine={id}"),
                "icons": [{ "src": "icon-192.png", "sizes": "192x192" }],
            }));
        }
    }
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static("application/manifest+json"))],
        Json(m),
    )
        .into_response()
}

async fn machines(cache: MachinesCache, port: u16, wt_port: u16) -> Json<serde_json::Value> {
    // Tests stand in other hosts for tailnet machines.
    if crate::testmode::enabled()
        && let Ok(list) = std::env::var("GLASS_TEST_MACHINES")
        && let Ok(list) = serde_json::from_str::<serde_json::Value>(&list)
    {
        return Json(serde_json::json!({ "machines": list, "groups": [] }));
    }
    let mut cache = cache.lock().await;
    if let Some((at, list)) = cache.as_ref()
        && at.elapsed() < MACHINES_TTL
    {
        return Json(serde_json::json!({ "machines": list, "groups": crate::admin::load_groups().groups }));
    }
    let list = match tailscale::machines().await {
        Ok(found) => {
            // Probe every machine at once; offline ones are skipped.
            let probes: Vec<_> = found
                .into_iter()
                .map(|m| {
                    tokio::spawn(async move {
                        let (wt_port, macs) = if m.is_self {
                            (Some(wt_port), Vec::new())
                        } else if m.online {
                            probe_glass(&m.dns, port).await.map_or((None, Vec::new()), |(p, macs)| (Some(p), macs))
                        } else {
                            (None, Vec::new())
                        };
                        if !macs.is_empty() {
                            crate::wol::remember(&m.dns, &macs);
                        }
                        let macs = if macs.is_empty() && !m.is_self {
                            crate::wol::known().remove(&m.dns).unwrap_or_default()
                        } else {
                            macs
                        };
                        MachineEntry {
                            glass: wt_port.is_some(),
                            machine: m,
                            wt_port,
                            macs,
                        }
                    })
                })
                .collect();
            let mut list = Vec::with_capacity(probes.len());
            for p in probes {
                if let Ok(entry) = p.await {
                    list.push(entry);
                }
            }
            list
        }
        Err(e) => {
            warn!("machines: {e:#}");
            Vec::new()
        }
    };
    *cache = Some((std::time::Instant::now(), list.clone()));
    Json(serde_json::json!({ "machines": list, "groups": crate::admin::load_groups().groups }))
}

/// This computer's name (looked up once: it's a process on macOS).
fn computer_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(crate::support::computer_name)
}

/// If a Glass host answers at `https://<dns>:<port>/config.json`, its WebTransport port.
/// Tries the port-less address first (it's there even when a host's web port had to move),
/// then the usual port.
async fn probe_glass(dns: &str, port: u16) -> Option<(u16, Vec<String>)> {
    for url in [
        format!("https://{dns}/config.json"),
        format!("https://{dns}:{port}/config.json"),
    ] {
        let Ok(out) = tokio::process::Command::new("curl")
            .args(["-fsS", "--max-time", "1.5", &url])
            .output()
            .await
        else {
            continue;
        };
        let config: Option<serde_json::Value> = serde_json::from_slice(&out.stdout).ok();
        if let Some(c) = config
            && let Some(port) = c["wtPort"].as_u64()
        {
            let macs = c["macs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(String::from))
                .collect();
            return Some((port as u16, macs));
        }
    }
    None
}

fn identity_hash(identity: &Identity) -> Vec<u8> {
    let text = identity.certificate_chain().as_slice()[0]
        .hash()
        .fmt(Sha256DigestFmt::BytesArray);
    serde_json::from_str(&text).unwrap_or_default()
}

/// The self-signed WebTransport certificate in use, replaced before it expires without a
/// restart: the endpoints take the new one for new connections (live ones carry on) and
/// /config.json sends its hash, which viewers fetch again when connecting fails.
struct SelfSigned {
    endpoints: Arc<Vec<Endpoint<Server>>>,
    listen: crate::listen::Listen,
    port: u16,
    wt_host: Option<String>,
    /// Its SHA-256, as /config.json sends it (`certHash`), and when it was made.
    current: Mutex<(Vec<u8>, std::time::SystemTime)>,
    /// One renewal at a time (the regular check and /config.json).
    renewing: tokio::sync::Mutex<()>,
}

impl SelfSigned {
    fn hash(&self) -> Vec<u8> {
        self.current.lock().unwrap().0.clone()
    }

    /// Checks every few minutes for as long as the host runs. Nothing in it returns an
    /// error, and should it panic it starts again rather than stop renewing.
    async fn keep_renewed(self: Arc<Self>) {
        loop {
            let this = self.clone();
            let run = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(SELF_SIGNED_CHECK).await;
                    this.renew_if_due().await;
                }
            });
            let Err(e) = run.await;
            warn!("WebTransport certificate: renewal stopped ({e}); starting it again");
        }
    }

    /// Replaces the certificate if it's due. A failure is logged and tried again later.
    async fn renew_if_due(&self) {
        let issued = self.current.lock().unwrap().1;
        if !self_signed_due(issued, std::time::SystemTime::now()) {
            return;
        }
        let _one = self.renewing.lock().await;
        // Renewed while this waited.
        if self.current.lock().unwrap().1 != issued {
            return;
        }
        match self.renew().await {
            Ok(()) => info!("WebTransport: new self-signed certificate"),
            Err(e) => warn!("WebTransport certificate: can't renew: {e:#}"),
        }
    }

    async fn renew(&self) -> Result<()> {
        // A host sharing the config directory may have renewed it already: that one's taken.
        let (identity, issued) = self_signed_identity(self.wt_host.as_deref()).await?;
        let hash = identity_hash(&identity);
        if hash != self.hash() {
            reload_wt(&self.endpoints, &identity, &self.listen, self.port)
                .context("switching to the new certificate")?;
        }
        *self.current.lock().unwrap() = (hash, issued);
        Ok(())
    }
}

/// Whether a self-signed certificate made at `issued` is due for replacement at `now`. By the
/// wall clock, which (unlike timers) runs on while the computer sleeps. Made in the future
/// means the clock went back: by more than a minute, and its validity may not have begun.
fn self_signed_due(issued: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    match now.duration_since(issued) {
        Ok(age) => age >= SELF_SIGNED_MAX_AGE,
        Err(ahead) => ahead.duration() > Duration::from_secs(60),
    }
}

/// Fails unless the certificate and key belong together, which wtransport takes for
/// granted (a mismatch panics in its `ServerConfig`).
fn check_identity(identity: &Identity) -> Result<()> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let chain: Vec<CertificateDer<'static>> = identity
        .certificate_chain()
        .as_slice()
        .iter()
        .map(|c| CertificateDer::from(c.der().to_vec()))
        .collect();
    anyhow::ensure!(!chain.is_empty(), "no certificate");
    // Whichever form the file had: `tailscale cert` writes SEC1 ("EC PRIVATE KEY"), ours is PKCS#8.
    let key = PrivateKeyDer::try_from(identity.private_key().secret_der().to_vec()).map_err(|e| anyhow::anyhow!("the private key: {e}"))?;
    rustls::sign::CertifiedKey::from_der(chain, key, &rustls::crypto::ring::default_provider())
        .context("the certificate and key don't match")?;
    Ok(())
}

/// Gives the endpoints (bound by `bind_wt_endpoints`, in the same order) a new identity.
fn reload_wt(
    endpoints: &[Endpoint<Server>],
    identity: &Identity,
    listen: &crate::listen::Listen,
    port: u16,
) -> Result<()> {
    check_identity(identity)?;
    for (endpoint, spec) in endpoints.iter().zip(wt_specs(listen)) {
        let config = wt_server_config(identity, port, &spec).map_err(|e| match e {
            WtBindError::Config(e) => e,
            WtBindError::AddrNotAvailable(m) => anyhow::anyhow!(m),
            WtBindError::Unavailable(e) => e.into(),
        })?;
        endpoint.reload_config(config, false)?;
    }
    Ok(())
}

/// Browsers accept a self-signed cert via `serverCertificateHashes` only if it is ECDSA
/// and valid for at most 14 days. It's saved and reused (and replaced before it expires)
/// so its hash stays stable across restarts, and hosts sharing a config dir share it.
/// Returns it with when it was made.
async fn self_signed_identity(wt_host: Option<&str>) -> Result<(Identity, std::time::SystemTime)> {
    let dir = crate::config_dir().join("certs");
    let (cert, key) = (dir.join("self-signed.crt"), dir.join("self-signed.key"));
    let now = std::time::SystemTime::now();
    if let Ok(made) = std::fs::metadata(&cert).and_then(|m| m.modified())
        && !self_signed_due(made, now)
        && let Ok(identity) = Identity::load_pemfiles(&cert, &key).await
        // Not half of another host's renewal (or edited): otherwise it's made anew.
        && check_identity(&identity).is_ok()
    {
        return Ok((identity, made));
    }
    let names = ["localhost", "127.0.0.1", "::1"]
        .map(String::from)
        .into_iter()
        .chain(wt_host.map(String::from));
    let identity = Identity::self_signed(names)?;
    // Not saving it costs the next restart a new hash, not this run its certificate.
    if let Err(e) = save_self_signed(&identity, &cert, &key) {
        warn!("WebTransport certificate: can't save it in {}: {e:#}", dir.display());
    }
    Ok((identity, now))
}

/// Writes the pair, each file whole (a temporary file renamed over it): the key first, as
/// the certificate's age is what says the pair is current. The key is never readable by others.
fn save_self_signed(identity: &Identity, cert: &std::path::Path, key: &std::path::Path) -> Result<()> {
    if let Some(dir) = cert.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let chain: String = identity.certificate_chain().as_slice().iter().map(|c| c.to_pem()).collect();
    write_whole(key, identity.private_key().to_secret_pem().as_bytes())?;
    write_whole(cert, chain.as_bytes())
}

fn write_whole(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    // Its own name, so hosts sharing the directory don't write into each other's.
    let n = N.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-{}-{n}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let written = opts
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.with_context(|| format!("writing {}", path.display()))
}

/// Changes whenever a web client file changes, so open tabs know to reload.
fn web_version(dir: &std::path::Path) -> String {
    let newest = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .unwrap_or_default();
    format!("{}", newest.as_millis())
}

/// Client log batches arrive as JSON lines; appended verbatim with a receive timestamp.
/// Feeds one congestion report (from a client, or the WebRTC bridge) to the adaptive bitrate.
fn apply_rate_report(shared: &Shared, report: crate::rate::Report) {
    let changed = shared
        .rate
        .lock()
        .unwrap()
        .report(report, std::time::Instant::now());
    if changed.is_some() {
        apply_bitrate_soon();
    }
}

/// Each remote (RTP) viewer's congestion-control estimate, as a cap on the shared encoders.
static REMOTE_CAPS: Mutex<Option<std::collections::HashMap<u64, u32>>> = Mutex::new(None);
static APPLIED_BPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The encoders' bitrate now (0 before it's first set): the WebRTC bridge sizes its queue
/// by it.
pub fn applied_bitrate() -> u32 {
    APPLIED_BPS.load(Ordering::Relaxed)
}

/// Sets (or with `None` removes) a remote viewer's bitrate cap.
pub fn set_remote_cap(viewer: u64, bps: Option<u32>) {
    {
        let mut caps = REMOTE_CAPS.lock().unwrap();
        let caps = caps.get_or_insert_with(Default::default);
        match bps {
            Some(b) => caps.insert(viewer, b),
            None => caps.remove(&viewer),
        };
    }
    apply_bitrate_soon();
}

/// Applies the bitrate off the caller's thread: changing it takes the streams' lock (held for
/// as long as a capture restart takes) and calls into the encoders, and the callers are the
/// tasks that send video and answer the viewer's pings, which mustn't wait on that. One thread,
/// so the newest rate is the last one the encoders hear.
fn apply_bitrate_soon() {
    static WORKER: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let _ = std::thread::Builder::new().name("glass-bitrate".into()).spawn(move || {
            while rx.recv().is_ok() {
                // However many came meanwhile, once covers them.
                while rx.try_recv().is_ok() {}
                if let Some(shared) = SHARED.get() {
                    apply_bitrate(shared, REAPPLY.swap(false, Ordering::Relaxed));
                }
            }
        });
        tx
    });
    let _ = worker.send(());
}

/// The encoders' bitrate: the tailnet clients' adaptive target, capped by every remote
/// viewer's estimate (they share the encoders, so the slowest link sets the rate).
fn apply_bitrate(shared: &Shared, again: bool) {
    let aimd = shared.rate.lock().unwrap().target();
    let cap = REMOTE_CAPS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|c| c.values().min().copied());
    let bps = cap.map_or(aimd, |c| c.min(aimd));
    let last = APPLIED_BPS.load(Ordering::Relaxed);
    // Ignore wiggles under 3% so encoders aren't poked twice a second.
    if !again && last != 0 && (bps as f64 - last as f64).abs() < last as f64 * 0.03 {
        return;
    }
    APPLIED_BPS.store(bps, Ordering::Relaxed);
    // Log real moves only: congestion control nudges the rate every half second.
    static LOGGED_BPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let logged = LOGGED_BPS.load(Ordering::Relaxed);
    if logged == 0 || (bps as f64 - logged as f64).abs() >= logged as f64 * 0.15 {
        LOGGED_BPS.store(bps, Ordering::Relaxed);
        let why = if cap.is_some_and(|c| c < aimd) {
            " (remote link)"
        } else {
            ""
        };
        info!("bitrate → {:.1} Mbps{why}", bps as f64 / 1e6);
    }
    shared.video.set_bitrate(bps);
    let _ = shared.events.send(ServerMsg::Bitrate { bps });
}

/// Re-applies the current bitrate, so encoders pick up a changed policy (sharp text).
pub fn reapply_policy() {
    REAPPLY.store(true, Ordering::Relaxed);
    apply_bitrate_soon();
}

/// The next bitrate applied goes to the encoders even if it hasn't changed.
static REAPPLY: AtomicBool = AtomicBool::new(false);

pub fn shared() -> Option<Arc<Shared>> {
    SHARED.get().cloned()
}

static SHARED: std::sync::OnceLock<Arc<Shared>> = std::sync::OnceLock::new();

/// The WebRTC bridge drops whole frames when its link backs up; the browser only sees
/// skipped frames, never damaged ones, so it reports no loss. The bridge reports it here.
pub fn bridge_congestion(dropped_frames: u32) {
    if let Some(shared) = SHARED.get() {
        let report = crate::rate::Report {
            dropped: dropped_frames,
            frames: 1,
            latency_ms: None,
            received_bps: None,
        };
        apply_rate_report(shared, report);
    }
}

const NOW_PLAYING_AFTER: Duration = Duration::from_secs(3);
/// About a first picture's worth, sent evenly over the first round trip (quinn paces it).
const QUIC_INITIAL_WINDOW: u64 = 128 * 1024;

/// QUIC's congestion control for viewers (`--congestion`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Congestion {
    /// Slows down for every loss (QUIC's usual).
    #[default]
    Cubic,
    /// Goes by the delivery rate and round trip: random loss barely slows it.
    Bbr,
}

static CONGESTION: std::sync::OnceLock<Congestion> = std::sync::OnceLock::new();

pub fn set_congestion(c: Congestion) {
    let _ = CONGESTION.set(c);
}

fn congestion() -> Congestion {
    CONGESTION.get().copied().unwrap_or_default()
}
/// Where a viewer of unknown link starts; it climbs fast from here (`rate`).
const CAUTIOUS_START_BPS: u32 = 2_000_000;
/// Further than a LAN or nearby Wi-Fi: maybe cellular.
const FAR_RTT: Duration = Duration::from_millis(40);
/// How long frames wait for a new viewer's size before going out at the current one.
const FIRST_VIEWPORT_WAIT: Duration = Duration::from_millis(600);
/// How long they wait for that size to be in force, once said.
const FIRST_SIZE_LIMIT: Duration = Duration::from_secs(5);

/// A viewer arrived over the internet (WebRTC): start the stream at a rate such links
/// usually take, instead of the LAN maximum, so the first keyframe isn't lost.
pub fn remote_viewer_joined() {
    cautious_start();
}

fn cautious_start() {
    if let Some(shared) = SHARED.get() {
        // (Asked as it joins, before it's on the list: anyone there is someone else.)
        let others = !crate::viewers::subscribe().borrow().is_empty();
        let changed = shared
            .rate
            .lock()
            .unwrap()
            .start_cautiously(CAUTIOUS_START_BPS, others, std::time::Instant::now());
        if changed.is_some() {
            apply_bitrate_soon();
        }
    }
}

/// Where client logs go; set once the server starts.
static CLIENT_LOG: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
/// Caps on log lines arriving over the control stream (remote clients).
const LOG_LINES_MAX: usize = 200;
const LOG_LINE_MAX: usize = 4096;

/// The client log starts over (keeping one old file) past this, since `POST /log` needs no
/// sign-in and anyone who can reach the page could otherwise fill the disk.
const CLIENT_LOG_MAX: u64 = 8 << 20;

async fn append_client_log(path: PathBuf, body: String) {
    use std::io::Write;
    let now = unix_now();
    let lines: String = body
        .lines()
        .take(LOG_LINES_MAX)
        .map(|l| format!("{now} {}\n", l.chars().take(LOG_LINE_MAX).collect::<String>()))
        .collect();
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > CLIENT_LOG_MAX) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(lines.as_bytes()));
    if let Err(e) = result {
        warn!("writing client log: {e}");
    }
    for line in body.lines().take(LOG_LINES_MAX).filter(|l| l.contains("\"level\":\"error\"")) {
        warn!(target: "client", "{}", line.chars().take(LOG_LINE_MAX).collect::<String>());
    }
}

fn unix_now() -> String {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", d.as_secs(), d.subsec_millis())
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    fn identity() -> Identity {
        let _ = rustls::crypto::ring::default_provider().install_default();
        Identity::self_signed(["localhost"]).unwrap()
    }

    #[test]
    fn a_first_viewport_being_applied_isnt_overtaken_by_the_timer() {
        let size = FirstSize::default();
        assert!(!size.settled());
        assert!(size.begin_first());
        // The timer goes off while the size is being applied: frames keep waiting.
        assert!(!size.give_up_waiting());
        assert!(!size.settled(), "a keyframe now would be the wrong size");
        size.settle();
        assert!(size.settled());
        assert!(!size.begin_first(), "only the first is applied at once");
        assert!(!size.give_up_waiting());
    }

    #[test]
    fn a_viewer_that_says_nothing_gets_frames_after_a_moment() {
        let size = FirstSize::default();
        assert!(size.give_up_waiting());
        assert!(size.settled());
        assert!(!size.begin_first(), "too late to be the first: an ordinary change");
    }

    #[tokio::test]
    async fn webtransport_binds_the_chosen_address_and_skips_a_taken_port() {
        let identity = identity();
        let listen = crate::listen::Listen::Explicit(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let hold = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let taken = hold.local_addr().unwrap().port();
        let (endpoints, port) = bind_wt(&identity, &listen, taken).unwrap();
        assert_eq!(endpoints.len(), 1);
        assert!(port > taken && port < taken.saturating_add(crate::PORT_TRIES), "{port}");
        assert_eq!(endpoints[0].local_addr().unwrap().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(endpoints[0].local_addr().unwrap().port(), port);
    }

    /// A renewed self-signed certificate is taken without rebinding: a viewer pinning the
    /// old hash is refused, one with the new hash (from /config.json) gets in.
    #[tokio::test]
    async fn webtransport_switches_to_a_renewed_certificate() {
        let old = identity();
        let listen = crate::listen::Listen::Explicit(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let (endpoints, _) = bind_wt(&old, &listen, 0).unwrap();
        let port = endpoints[0].local_addr().unwrap().port();
        let endpoints = Arc::new(endpoints);
        let server = endpoints.clone();
        tokio::spawn(async move {
            loop {
                let incoming = server[0].accept().await;
                tokio::spawn(async move {
                    if let Ok(request) = incoming.await
                        && let Ok(conn) = request.accept().await
                    {
                        conn.closed().await;
                    }
                });
            }
        });
        let connects = |hash: Vec<u8>| async move {
            let digest: [u8; 32] = hash.try_into().unwrap();
            let config = wtransport::ClientConfig::builder()
                .with_bind_default()
                .with_server_certificate_hashes([wtransport::tls::Sha256Digest::new(digest)])
                .build();
            let client = Endpoint::client(config).unwrap();
            tokio::time::timeout(
                Duration::from_secs(5),
                client.connect(format!("https://127.0.0.1:{port}/")),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map(|_| ()).map_err(|e| e.to_string()))
            .inspect_err(|e| eprintln!("connect: {e}"))
            .is_ok()
        };
        assert!(connects(identity_hash(&old)).await, "the first certificate");
        let new = identity();
        reload_wt(&endpoints, &new, &listen, port).unwrap();
        assert_eq!(endpoints[0].local_addr().unwrap().port(), port, "same socket");
        assert!(!connects(identity_hash(&old)).await, "the old hash is refused");
        assert!(connects(identity_hash(&new)).await, "the new hash gets in");
    }

    #[test]
    fn self_signed_renewal_goes_by_the_wall_clock() {
        let made = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let day = Duration::from_secs(86400);
        assert!(!self_signed_due(made, made));
        assert!(!self_signed_due(made, made + 9 * day));
        assert!(self_signed_due(made, made + 10 * day), "ten days old");
        // Slept through the renewal and past expiry: due as soon as it's checked.
        assert!(self_signed_due(made, made + 30 * day));
        assert!(!self_signed_due(made, made - Duration::from_secs(5)), "a small clock correction");
        assert!(self_signed_due(made, made - day), "made in the future: the clock went back");
    }

    /// A certificate with another's key is refused before wtransport (which would panic) sees it.
    #[tokio::test]
    async fn a_mismatched_certificate_and_key_are_refused() {
        let (a, b) = (identity(), identity());
        assert!(check_identity(&a).is_ok());
        let mixed = Identity::new(a.certificate_chain().clone(), b.private_key().clone_key());
        assert!(check_identity(&mixed).is_err());
        let listen = crate::listen::Listen::Explicit(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        let (endpoints, port) = bind_wt(&a, &listen, 0).unwrap();
        assert!(reload_wt(&endpoints, &mixed, &listen, port).is_err());
    }

    #[tokio::test]
    async fn a_saved_self_signed_pair_loads_back() {
        let dir = std::env::temp_dir().join(format!("glass-wt-cert-{}", std::process::id()));
        let (cert, key) = (dir.join("self-signed.crt"), dir.join("self-signed.key"));
        let first = identity();
        save_self_signed(&first, &cert, &key).unwrap();
        // Saved again over the first, as a renewal does.
        let second = identity();
        save_self_signed(&second, &cert, &key).unwrap();
        let loaded = Identity::load_pemfiles(&cert, &key).await.unwrap();
        assert!(check_identity(&loaded).is_ok());
        assert_eq!(identity_hash(&loaded), identity_hash(&second));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "no temporary files left: {left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
