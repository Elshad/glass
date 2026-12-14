//! Remote video as RTP H.264 tracks (one per display), for WebRTC viewers. Congestion is
//! handled the way browsers do for video calls: Google Congestion Control over
//! transport-cc picks the rate, lost packets are resent (NACK/RTX), and a keyframe is sent
//! only when the browser asks (PLI/FIR). The SCTP data channels this replaces back off like
//! TCP and stall on a long link.
//!
//! Frames come straight from the shared encoders (`Shared::frames`); the bridge's loopback
//! WebTransport session still carries sign-in, control, input, files and audio.
//!
//! A frame's RTP timestamp also says which picture it shows: its lowest bits count the
//! changes (a refinement of a still picture keeps the count; see [`stamp`]). The browser
//! reads it per frame (requestVideoFrameCallback), so sharp text's lossless picture can stay
//! on top of the `<video>` until the screen really changes, as it does on the canvas, even
//! when frames go by without being seen.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytes::Bytes;
use rtc::interceptor::{
    Attribute, BandwidthEstimator, EstimatorStats, Gcc, Interceptor, NackResponderBuilder,
    PacerBuilder, Packet, PacketReport, Slot, StreamInfo, TaggedPacket,
};
use rtc::media_stream::MediaStreamTrack;
use rtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp_transceiver::rtp_sender::{
    RTCPFeedback, RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters,
    RTCRtpEncodingParameters, RTCRtpRtxParameters, RtpCodecKind,
};
use rtc::rtp::packetizer::Packetizer;
use rtc::sansio::Protocol;
use tokio::sync::broadcast;
use tracing::{debug, info};
use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
use webrtc::media_stream::track_local::{TrackLocal, TrackLocalEvent};
use webrtc::peer_connection::{
    CongestionFeedback, MediaEngine, PeerConnection, Registry, configure_congestion_control,
    register_default_interceptors,
};
use webrtc::rtp_transceiver::RtpSender;

/// Where congestion control starts: a typical internet link already gives a readable
/// picture here.
const INITIAL_BPS: f64 = 5_000_000.0;
const MIN_BPS: f64 = 1_000_000.0;
const MAX_BPS: f64 = 40_000_000.0;
/// The pacer releases at exactly the target it's given; pace above what the encoder is
/// asked for so a keyframe drains in a few frame times, not a second.
const PACING_FACTOR: f64 = 2.0;
/// Headroom left for retransmissions when the estimate sets the encoder's bitrate.
const ENCODER_SHARE: f64 = 0.85;
/// A browser's keyframe requests are honoured at most this often per display.
const KEYFRAME_SPACING: Duration = Duration::from_secs(1);
/// Displays carried at most (offers ask for this many video m-lines).
pub const MAX_TRACKS: usize = glass_proto::MAX_STREAMS;

const H264: &str = "video/H264";
/// What the browser reads RTP packets up to (and what webrtc's own sample tracks use).
const RTP_MTU: usize = 1200;
/// The H.264 RTP clock.
const CLOCK_RATE: u64 = 90_000;

/// Timestamp bits that carry the change count.
const CHANGE_BITS: u32 = 0xf;

/// The RTP timestamp a frame goes out with: `ts`, its lowest four bits replaced by `changes`
/// (how many changes its track has sent, wrapping; a refinement of a still picture doesn't
/// count). 15/90000 s doesn't matter to playout, and successive frames are at least a
/// millisecond (90 ticks) apart, so it still only ever goes forward.
pub fn stamp(ts: u32, changes: u32) -> u32 {
    (ts & !CHANGE_BITS) | (changes & CHANGE_BITS)
}

/// RTP ticks for a gap between captures.
fn ticks(gap_us: u64) -> u32 {
    (gap_us * CLOCK_RATE / 1_000_000) as u32
}

/// The newest change (not refinement) sent on each track, as its RTP timestamp: a lossless
/// picture names it, so the browser can tell whether a newer change has overtaken the
/// picture on its way (see `crate::lossless`).
#[derive(Default)]
pub struct Stamps(std::sync::Mutex<[Option<u32>; MAX_TRACKS]>);

impl Stamps {
    fn record(&self, stream: usize, ts: u32) {
        if let Some(slot) = self.0.lock().unwrap().get_mut(stream) {
            *slot = Some(ts);
        }
    }

    /// The newest change sent on `stream`, if any has been.
    pub fn latest(&self, stream: u8) -> Option<u32> {
        self.0.lock().unwrap().get(stream as usize).copied().flatten()
    }
}

fn h264(pt: u8, profile_level_id: &str) -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: H264.to_owned(),
            clock_rate: 90_000,
            channels: 0,
            sdp_fmtp_line: format!(
                "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id={profile_level_id}"
            ),
            // nack, nack pli and transport-cc are added by the interceptor helpers (they
            // only touch codecs already registered, so register codecs first).
            rtcp_feedback: vec![RTCPFeedback {
                typ: "ccm".to_owned(),
                parameter: "fir".to_owned(),
            }],
        },
        payload_type: pt,
    }
}

fn rtx(pt: u8, apt: u8) -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        rtp_codec: RTCRtpCodec {
            mime_type: "video/rtx".to_owned(),
            clock_rate: 90_000,
            channels: 0,
            sdp_fmtp_line: format!("apt={apt}"),
            rtcp_feedback: vec![],
        },
        payload_type: pt,
    }
}

/// H.264 in the profiles browsers offer. VideoToolbox emits High; Chrome offers 64001f,
/// Safari 640c1f, everyone 42e01f (matching compares profile bytes only, not the level).
pub fn media_engine() -> Result<MediaEngine> {
    let mut m = MediaEngine::default();
    for (pt, plid, rtx_pt) in [
        (102u8, "640033", 103u8),
        (104, "640c33", 105),
        (106, "4d0033", 107),
        (108, "42e033", 109),
    ] {
        m.register_codec(h264(pt, plid), RtpCodecKind::Video)?;
        m.register_codec(rtx(rtx_pt, pt), RtpCodecKind::Video)?;
    }
    Ok(m)
}

/// GCC's estimate, made quicker and safer for a screen stream:
/// - Quicker: GCC (as implemented here) grows ~8%/s and never probes. While the stream
///   really uses what it has and GCC isn't backing off, a boost adds 15% a second; any
///   GCC decrease resets it.
/// - Safer: a still screen sends little, and GCC keeps growing anyway; so the published
///   rate stays within twice the best rate actually delivered recently (min 5 Mb/s), so
///   the first motion after a pause doesn't hit the link with an unproven burst.
///
/// The encoder follows the published rate; the pacer runs `PACING_FACTOR` above it.
struct GlassEstimator {
    inner: Gcc,
    target: Arc<AtomicU64>,
    published: f64,
    boost: f64,
    last_gcc: f64,
    last_step: Instant,
    /// Delivered (acknowledged) bytes, by report time, over the last second.
    acked: VecDeque<(Instant, usize)>,
    /// Best delivered rate per second over the last 10 s.
    peaks: VecDeque<(Instant, f64)>,
}

const BOOST_STEP: f64 = 1.15;
const PROVEN_WINDOW: Duration = Duration::from_secs(10);

impl GlassEstimator {
    fn new(inner: Gcc, target: Arc<AtomicU64>) -> Self {
        let gcc = inner.target_bitrate();
        Self {
            inner,
            target,
            published: gcc,
            boost: 1.0,
            last_gcc: gcc,
            last_step: Instant::now(),
            acked: VecDeque::new(),
            peaks: VecDeque::new(),
        }
    }

    fn update(&mut self, now: Instant) {
        let gcc = self.inner.target_bitrate();
        while self
            .acked
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(1))
        {
            self.acked.pop_front();
        }
        let delivered = self.acked.iter().map(|(_, n)| *n).sum::<usize>() as f64 * 8.0;
        if gcc < self.last_gcc * 0.97 {
            self.boost = 1.0; // GCC saw congestion: no extra push.
        } else if now.duration_since(self.last_step) >= Duration::from_secs(1) {
            self.last_step = now;
            self.peaks.push_back((now, delivered));
            while self
                .peaks
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > PROVEN_WINDOW)
            {
                self.peaks.pop_front();
            }
            if delivered >= self.published * 0.8 {
                self.boost = (self.boost * BOOST_STEP).min(MAX_BPS / gcc.max(1.0));
            }
        }
        self.last_gcc = gcc;
        let proven = self.peaks.iter().map(|(_, b)| *b).fold(0.0, f64::max);
        let ceiling = (proven * 2.0).max(INITIAL_BPS);
        self.published = (gcc * self.boost).min(ceiling).clamp(MIN_BPS, MAX_BPS);
        self.target
            .store(self.published.to_bits(), Ordering::Relaxed);
    }
}

impl BandwidthEstimator for GlassEstimator {
    fn on_reports(&mut self, now: Instant, reports: &[PacketReport]) {
        self.inner.on_reports(now, reports);
        let arrived: usize = reports.iter().filter(|r| r.arrived).map(|r| r.size).sum();
        if arrived > 0 {
            self.acked.push_back((now, arrived));
        }
        self.update(now);
    }
    /// Only the pacer reads this (so never take the encoder target from stats).
    fn target_bitrate(&self) -> f64 {
        self.published * PACING_FACTOR
    }
    fn handle_timeout(&mut self, now: Instant) {
        self.inner.handle_timeout(now);
        self.update(now);
    }
    fn poll_timeout(&self) -> Option<Instant> {
        self.inner.poll_timeout()
    }
    fn stats(&self) -> EstimatorStats {
        self.inner.stats()
    }
}

/// Delivers keyframe requests (PLI/FIR) to the application; other RTCP stops here, except
/// that messages carrying attributes still pass on (they carry target-bitrate updates).
#[derive(Default)]
struct KeyframeRequestForwarder {
    read: VecDeque<TaggedPacket>,
    write: VecDeque<TaggedPacket>,
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for KeyframeRequestForwarder {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = rtc::shared::error::Error;
    type Time = Instant;

    fn handle_read(&mut self, mut msg: TaggedPacket) -> Result<(), Self::Error> {
        if let Packet::Rtcp(packets) = &msg.message.packet {
            let keep: Vec<Box<dyn rtc::rtcp::Packet>> = packets
                .iter()
                .filter(|p| {
                    let a = p.as_any();
                    a.is::<PictureLossIndication>() || a.is::<FullIntraRequest>()
                })
                .cloned()
                .collect();
            if keep.is_empty() {
                if msg.message.attributes.is_empty() {
                    return Ok(());
                }
                msg.message.packet = Packet::Rtcp(vec![]);
            } else {
                msg.message.packet = Packet::Rtcp(keep);
                msg.message.add(Attribute::DeliverToApplication);
            }
        }
        self.read.push_back(msg);
        Ok(())
    }
    fn poll_read(&mut self) -> Option<TaggedPacket> {
        self.read.pop_front()
    }
    fn handle_write(&mut self, msg: TaggedPacket) -> Result<(), Self::Error> {
        self.write.push_back(msg);
        Ok(())
    }
    fn poll_write(&mut self) -> Option<TaggedPacket> {
        self.write.pop_front()
    }
}

impl Interceptor for KeyframeRequestForwarder {
    fn bind_local_stream(&mut self, _: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _: &StreamInfo) {}
}

/// Interceptors: congestion control (GCC over transport-cc), pacer, NACK responder with a
/// history long enough for a 1440p keyframe, and the keyframe-request forwarder. Returns
/// the estimate the encoder should follow.
pub fn registry(media: &mut MediaEngine) -> Result<(Registry, Arc<AtomicU64>)> {
    let target = Arc::new(AtomicU64::new(INITIAL_BPS.to_bits()));
    let estimator = GlassEstimator::new(Gcc::new(INITIAL_BPS, MIN_BPS, MAX_BPS), target.clone());
    let r =
        configure_congestion_control(Registry::new(), estimator, CongestionFeedback::Twcc, media)?;
    let r = register_default_interceptors(r, media)?;
    let r = r
        .with(
            Slot::Pacer,
            PacerBuilder::new()
                .with_target_bitrate(INITIAL_BPS * PACING_FACTOR)
                .build(),
        )
        .with(
            Slot::NackResponder,
            NackResponderBuilder::new().with_size(4096).build(),
        )
        .with(Slot::from(14_000), KeyframeRequestForwarder::default());
    Ok((r, target))
}

/// How many video m-lines the browser offered (the tracks it can take), up to MAX_TRACKS.
pub fn offered_video(sdp: &str) -> usize {
    sdp.lines()
        .filter(|l| l.starts_with("m=video"))
        .count()
        .min(MAX_TRACKS)
}

pub struct VideoOut {
    index: usize,
    track: Arc<TrackLocalStaticRTP>,
    sender: Arc<dyn RtpSender>,
    /// Splits frames into packets; timestamps are set per frame (see [`stamp`]).
    packetizer: Box<dyn Packetizer + Send>,
}

fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    u32::from_be_bytes(b)
}

/// Binds one track per offered video m-line, in order: track i carries display stream i.
/// Call after the remote offer is set and before creating the answer.
pub async fn add_tracks(pc: &Arc<dyn PeerConnection>, count: usize) -> Result<Vec<VideoOut>> {
    let mut outs = Vec::new();
    for index in 0..count {
        let ssrc = random_u32();
        let codec = h264(0, "640033").rtp_codec;
        let packetizer = Box::new(rtc::rtp::packetizer::new_packetizer(
            Instant::now(),
            RTP_MTU,
            0, // set per packet, once negotiated
            ssrc,
            codec.payloader()?,
            Box::new(rtc::rtp::sequence::new_random_sequencer()),
            CLOCK_RATE as u32,
        ));
        let track = Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
            // a=msid:<stream id> <track id>; the browser reads streams[0].id.
            format!("glass-display-{index}"),
            format!("glass-video-{index}"),
            format!("display {index}"),
            RtpCodecKind::Video,
            vec![RTCRtpEncodingParameters {
                rtp_coding_parameters: RTCRtpCodingParameters {
                    ssrc: Some(ssrc),
                    rtx: Some(RTCRtpRtxParameters { ssrc: random_u32() }),
                    ..Default::default()
                },
                codec,
                ..Default::default()
            }],
        )));
        let sender = pc.add_track(track.clone() as Arc<dyn TrackLocal>).await?;
        outs.push(VideoOut {
            index,
            track,
            sender,
            packetizer,
        });
    }
    Ok(outs)
}

/// The negotiated payload type that matches what we send (High, else the closest).
async fn negotiated_pt(sender: &Arc<dyn RtpSender>) -> Result<u8> {
    let p = sender.get_parameters().await?;
    let h264s: Vec<_> = p
        .rtp_parameters
        .codecs
        .iter()
        .filter(|c| c.rtp_codec.mime_type.eq_ignore_ascii_case(H264))
        .filter(|c| c.rtp_codec.sdp_fmtp_line.contains("packetization-mode=1"))
        .collect();
    let plid = |c: &RTCRtpCodecParameters| {
        c.rtp_codec
            .sdp_fmtp_line
            .split(';')
            .find_map(|kv| kv.trim().strip_prefix("profile-level-id="))
            .map(str::to_ascii_lowercase)
            .unwrap_or_default()
    };
    for prefix in ["6400", "640c", "4d00", "42e0", "4200"] {
        if let Some(c) = h264s.iter().find(|c| plid(c).starts_with(prefix)) {
            return Ok(c.payload_type);
        }
    }
    h264s
        .first()
        .map(|c| c.payload_type)
        .context("no H.264 negotiated")
}

/// What the pump needs from the session it serves.
pub struct Viewer {
    /// Video is sent only once the viewer has signed in, and only while it's watching.
    pub authed: tokio::sync::watch::Receiver<bool>,
    pub watching: tokio::sync::watch::Receiver<bool>,
    /// Identifies this viewer's bitrate cap among all remote viewers.
    pub id: u64,
    /// Where the changes sent are noted, for this viewer's lossless pictures.
    pub stamps: Arc<Stamps>,
}

/// Sends encoded frames to the browser until the connection ends.
pub async fn pump(outs: Vec<VideoOut>, target: Arc<AtomicU64>, mut viewer: Viewer) -> Result<()> {
    let shared = crate::server::shared().context("server not running")?;
    viewer.authed.wait_for(|a| *a).await?;
    let mut frames = shared.frames.subscribe();

    let mut tracks = Vec::new();
    for out in outs {
        let pt = negotiated_pt(&out.sender).await?;
        info!(
            "remote video: display {} as RTP (payload type {pt})",
            out.index
        );
        // Keyframe requests (PLI/FIR) arrive on the track's own event stream.
        let track = out.track.clone();
        let stream = out.index as u8;
        let video = shared.video.clone();
        tokio::spawn(async move {
            let mut last = None::<Instant>;
            while let Some(ev) = track.poll().await {
                if matches!(ev, TrackLocalEvent::OnRtcpPacket(_))
                    && last.is_none_or(|t| t.elapsed() >= KEYFRAME_SPACING)
                {
                    last = Some(Instant::now());
                    debug!("remote video: keyframe requested for display {stream}");
                    video.request_keyframe(Some(stream));
                }
            }
        });
        tracks.push((out, pt, None::<u32>));
    }
    // Frames already in flight began before this viewer: start each display on a keyframe.
    shared.video.request_keyframe(None);
    let mut started = [false; MAX_TRACKS];
    let mut last_capture = [None::<u64>; MAX_TRACKS];
    let mut changes = [0u32; MAX_TRACKS];

    let mut report = tokio::time::interval(Duration::from_millis(500));
    let mut capped = false;
    let mut sent_bytes = 0usize;
    let mut last_log = Instant::now();
    loop {
        tokio::select! {
            frame = frames.recv() => {
                let frame = match frame {
                    Ok(f) => f,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Skipped frames break the reference chain: restart on keyframes.
                        started = [false; MAX_TRACKS];
                        shared.video.request_keyframe(None);
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                };
                let s = frame.stream as usize;
                let Some((out, pt, ts)) = tracks.get_mut(s) else { continue };
                if !*viewer.watching.borrow() {
                    started[s] = false;
                    continue;
                }
                // RTP tracks are H.264; crate::codec keeps HEVC off while one is open, so
                // HEVC frames here are only the tail of a switch.
                if frame.hevc {
                    started[s] = false;
                    continue;
                }
                if !started[s] && !frame.keyframe {
                    continue;
                }
                // The first frame after a (re)start counts as a change: changes may have gone
                // unsent meanwhile, and a picture kept over the video would hide them.
                let refresh = frame.refresh && started[s];
                if !refresh {
                    changes[s] = changes[s].wrapping_add(1);
                }
                started[s] = true;
                // RTP time advances by the real gap between captures (a still screen
                // sends rarely), so the browser plays each frame at the right moment.
                let gap = last_capture[s]
                    .map(|t| frame.capture_us.saturating_sub(t))
                    .unwrap_or(16_667)
                    .clamp(1_000, 1_000_000);
                last_capture[s] = Some(frame.capture_us);
                sent_bytes += frame.data.len();
                let next = match *ts {
                    Some(prev) => prev.wrapping_add(ticks(gap)),
                    None => random_u32(),
                };
                *ts = Some(next);
                let at = stamp(next, changes[s]);
                if !refresh {
                    viewer.stamps.record(s, at);
                }
                let data = Bytes::copy_from_slice(&frame.data);
                for mut packet in out.packetizer.packetize(Instant::now(), &data, 0)? {
                    packet.header.timestamp = at;
                    packet.header.payload_type = *pt;
                    out.track.write_rtp_with_extensions(packet, &[]).await?;
                }
            }
            _ = report.tick() => {
                // Paused: nothing's sent, so its estimate is about nothing, and the others
                // shouldn't wait on it.
                let watching = *viewer.watching.borrow();
                if !watching && capped {
                    crate::server::set_remote_cap(viewer.id, None);
                    capped = false;
                }
                let bps = f64::from_bits(target.load(Ordering::Relaxed));
                if watching {
                    crate::server::set_remote_cap(viewer.id, Some((bps * ENCODER_SHARE) as u32));
                    capped = true;
                }
                if last_log.elapsed() >= Duration::from_secs(10) {
                    let sent = sent_bytes as f64 * 8.0 / last_log.elapsed().as_secs_f64() / 1e6;
                    info!("remote video: estimate {:.1} Mb/s, sending {sent:.1} Mb/s", bps / 1e6);
                    sent_bytes = 0;
                    last_log = Instant::now();
                }
            }
            changed = viewer.watching.changed() => {
                if changed.is_err() { return Ok(()) }
                if *viewer.watching.borrow() {
                    shared.video.request_keyframe(None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_timestamp_bits_count_changes_and_time_still_goes_forward() {
        assert_eq!(stamp(1000, 0), 992);
        assert_eq!(stamp(1000, 3), 995);
        assert_eq!(stamp(1000, 17), 993, "the count wraps");
        assert_eq!(stamp(u32::MAX, 0), u32::MAX - 15);
        // The smallest gap between frames still moves forward whatever the bits.
        assert_eq!(ticks(1_000), 90);
        assert_eq!(ticks(16_667), 1500);
        let (a, b) = (stamp(4000, 15), stamp(4000u32.wrapping_add(ticks(1_000)), 0));
        assert!(b.wrapping_sub(a) > 0 && b.wrapping_sub(a) < 1 << 31);
    }

    #[test]
    fn stamps_keep_each_tracks_newest_change() {
        let stamps = Stamps::default();
        assert_eq!(stamps.latest(0), None);
        stamps.record(0, 10);
        stamps.record(0, 20);
        stamps.record(1, 7);
        stamps.record(MAX_TRACKS, 1); // no such track: ignored
        assert_eq!((stamps.latest(0), stamps.latest(1), stamps.latest(2)), (Some(20), Some(7), None));
    }

    #[test]
    fn counts_offered_video_lines() {
        let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n";
        assert_eq!(offered_video(sdp), 2);
        assert_eq!(offered_video("v=0\r\nm=application 9 x\r\n"), 0);
        let many = "m=video 9 x\r\n".repeat(9);
        assert_eq!(offered_video(&many), MAX_TRACKS);
    }

    #[test]
    fn estimate_stays_within_what_was_proven() {
        let target = Arc::new(AtomicU64::new(0));
        let mut est = GlassEstimator::new(Gcc::new(INITIAL_BPS, MIN_BPS, MAX_BPS), target.clone());
        let t0 = Instant::now();
        // Nothing delivered yet (a still screen): no boost, and held at the starting rate.
        for i in 0..30 {
            est.handle_timeout(t0 + Duration::from_millis(100 * i));
        }
        let published = f64::from_bits(target.load(Ordering::Relaxed));
        assert!(published <= INITIAL_BPS * 1.001, "{published}");
        assert!(published >= MIN_BPS);
        assert_eq!(est.boost, 1.0);
        assert_eq!(est.target_bitrate(), published * PACING_FACTOR);
    }

    #[test]
    fn engine_registers_the_profiles_browsers_offer() {
        let _ = media_engine().unwrap();
    }
}
