//! str0m Sans-I/O WebRTC session driver
//!
//! Each RtcSession wraps a str0m `Rtc` instance and drives it via
//! a tokio task that multiplexes TCP I/O, RTP broadcast, audio, and
//! text forwarding through a single event loop.

use super::data_channel::InputDataChannel;
use super::media_track::{rtp_util, Feedback, QueuedFrame, VideoRtpClock, VideoSender};
use super::pacing::{Pacer, Startup};
use super::tcp_framing::{OutputBuffer, TcpFrameDecoder};
use super::video_format::{constrained_baseline, offered_h264_level, rtc_codec};
use super::WebRTCError;
use crate::audio::AudioPacket;
use crate::clipboard::ClipboardReceiver;
use crate::config::VideoCodec;
use crate::file_upload::FileUploadHandler;
use crate::input::human::HumanInputSender;
use crate::input::repeat::RepeatClock;
use crate::input::{InputEvent, InputEventData};
use crate::runtime_settings::RuntimeSettings;
use crate::web::SharedState;

use log::{debug, error, info, warn};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use str0m::change::SdpOffer;
use str0m::channel::{ChannelData, ChannelId};
use str0m::media::{MediaKind, MediaTime, Mid, Pt};
use str0m::net::{self, Protocol};
use str0m::rtp::{Extension, ExtensionValues, SeqNo};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};

/// A single str0m WebRTC session bound to a TCP connection.
pub struct RtcSession {
    /// Unique session ID
    pub id: String,
    /// The str0m Sans-I/O instance
    pub rtc: Rtc,
    /// Video media line ID (set after SDP negotiation)
    pub video_mid: Option<Mid>,
    /// Audio media line ID (set after SDP negotiation)
    pub audio_mid: Option<Mid>,
    /// DataChannel ID for input
    pub dc_id: Option<ChannelId>,
    /// Negotiated video payload type (discovered from SDP, e.g. H264 PT)
    video_pt: Option<Pt>,
    /// Negotiated audio payload type (discovered from SDP)
    audio_pt: Option<Pt>,
    video_codec: VideoCodec,
    h264_level: Option<u8>,
    h264_ready: bool,
    video_limit_owner: Option<Arc<SharedState>>,
    /// Whether the session is connected
    pub connected: bool,
    /// RTP sequence counter for video (str0m RTP mode needs us to supply seq)
    video_seq: u64,
    video_bytes: u64,
    pub(super) output: OutputBuffer,
    startup: Startup,
    pacer: Option<Pacer>,
    video_clock: VideoRtpClock,
    /// RTP sequence counter for audio
    audio_seq: u64,
    /// Client microphone/camera uplink state (lazy pipelines, uplink payload types)
    pub(super) uplink: crate::uplink::UplinkSession,
}

impl RtcSession {
    /// Create a new RtcSession with str0m configured for ICE-lite + RTP mode.
    pub fn new(id: String, video_codec: VideoCodec, offer_sdp: &str) -> Self {
        let now = Instant::now();
        let h264_level = offered_h264_level(offer_sdp);
        let mut builder = Rtc::builder()
            .set_ice_lite(true)
            .set_rtp_mode(true)
            .set_extension(5, Extension::PlayoutDelay)
            .clear_codecs()
            .enable_opus(true);
        // str0m has a shared codec table. Keep the initial PTs distinct
        // (VP8 uses 96/97), then bind negotiated PTs per MID below.
        builder = builder
            .enable_vp8(true)
            .enable_vp9(video_codec == VideoCodec::VP9)
            .enable_av1(video_codec == VideoCodec::AV1);
        builder.codec_config().add_h264(
            120.into(),
            Some(121.into()),
            true,
            0x42e000 | u32::from(h264_level.unwrap_or(31)),
        );
        let rtc = builder.build(now);

        Self {
            id,
            rtc,
            video_mid: None,
            audio_mid: None,
            dc_id: None,
            video_pt: None,
            audio_pt: None,
            video_codec,
            h264_level,
            h264_ready: false,
            video_limit_owner: None,
            connected: false,
            video_seq: 0,
            video_bytes: 0,
            output: OutputBuffer::default(),
            startup: Startup::Local,
            pacer: None,
            video_clock: VideoRtpClock::default(),
            audio_seq: 0,
            uplink: crate::uplink::UplinkSession::default(),
        }
    }

    /// Add a TCP passive ICE candidate for the given listen address.
    pub fn add_local_tcp_candidate(&mut self, addr: SocketAddr) -> Result<(), WebRTCError> {
        use str0m::net::TcpType;
        let candidate = Candidate::builder()
            .tcp()
            .host(addr)
            .tcptype(TcpType::Passive)
            .build()
            .map_err(|e| WebRTCError::IceError(format!("Failed to build TCP candidate: {}", e)))?;
        self.rtc.add_local_candidate(candidate);
        Ok(())
    }

    /// Accept an SDP offer and return the SDP answer string.
    pub fn accept_offer(&mut self, offer_sdp: &str) -> Result<String, WebRTCError> {
        if self.video_codec == VideoCodec::H264 && self.h264_level.is_none() {
            return Err(WebRTCError::MediaError("IVNC_VIDEO_UNSUPPORTED: H.264 Constrained Baseline with packetization-mode=1 is required".into()));
        }
        // str0m defaults to passive for actpass. Select active before it
        // initializes DTLS and SCTP, consistently across all bundled m-lines.
        let offer_sdp = offer_sdp.replace("\na=setup:actpass", "\na=setup:passive");
        let offer = SdpOffer::from_sdp_string(&offer_sdp)
            .map_err(|e| WebRTCError::SdpError(format!("Failed to parse SDP offer: {}", e)))?;

        let answer = self
            .rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|e| WebRTCError::SdpError(format!("Failed to accept offer: {}", e)))?;

        // Keep str0m lite for its disconnect timeout. Advertising lite makes
        // Chrome defer USE-CANDIDATE until a later check. The controlled lite
        // agent accepts nomination on the first such request, unblocking DTLS.
        let answer = answer.to_sdp_string().replace("\na=ice-lite\r\n", "\n");
        // Validate the actual sending section. An accepted camera or a VP8
        // entry elsewhere in the codec table cannot satisfy the screen.
        for section in answer.split("\nm=").skip(1) {
            let fields: Vec<_> = section
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            if fields.len() < 4 || fields[1] == "0" {
                continue;
            }
            if fields[0] == "application" {
                self.startup = Startup::WaitingForChannel;
                continue;
            }
            let Some(mid) = section
                .lines()
                .find_map(|s| s.strip_prefix("a=mid:"))
                .map(Mid::from)
            else {
                continue;
            };
            let Some(media) = self.rtc.media(mid) else {
                continue;
            };
            let direction = media.direction();
            let pt = |codec| {
                negotiated_payload(&self.rtc, mid, codec).filter(|p| {
                    fields[3..]
                        .iter()
                        .any(|n| n.parse::<u8>().ok() == Some(**p))
                })
            };
            use str0m::format::Codec;
            if direction.is_sending() {
                match media.kind() {
                    MediaKind::Video if self.video_mid.is_none() => {
                        self.video_mid = Some(mid);
                        self.video_pt = pt(rtc_codec(self.video_codec));
                    }
                    MediaKind::Audio if self.audio_mid.is_none() => {
                        self.audio_mid = Some(mid);
                        self.audio_pt = pt(Codec::Opus);
                    }
                    _ => {}
                }
            }
            if direction.is_receiving() {
                match media.kind() {
                    MediaKind::Audio => {
                        if let Some(p) = pt(Codec::Opus) {
                            self.uplink.set_audio(mid, *p);
                        }
                    }
                    MediaKind::Video => self.uplink.set_video(
                        mid,
                        pt(Codec::Vp8).map(|p| *p),
                        pt(Codec::H264).map(|p| *p),
                    ),
                }
            }
        }
        if self.video_pt.is_none() {
            return Err(WebRTCError::MediaError(format!(
                "IVNC_VIDEO_UNSUPPORTED: no compatible {} video format",
                self.video_codec.as_str()
            )));
        }
        Ok(answer)
    }

    fn video_feedback(
        &self,
        now: Instant,
        kbps: u32,
        minimum: u32,
        sending_recovery: bool,
    ) -> Feedback {
        let pacer = self.pacer.as_ref();
        let starting = pacer.map_or_else(|| self.startup.waiting(now), Pacer::starting);
        let blocked = match pacer {
            Some(p) => !sending_recovery && p.blocked(self.output.bytes, kbps),
            None => starting && self.video_bytes != 0,
        };
        Feedback {
            blocked: self.output.video_blocked(now) || blocked,
            queued: self.output.len() != 0,
            // At 1500 kbit/s x264's initial 160 ms buffer holds about 30 KB.
            limit: if starting {
                Some(minimum.max(1500))
            } else {
                pacer.and_then(Pacer::limit)
            },
            fast: pacer.is_some_and(Pacer::fast),
        }
    }

    pub fn register_video_limit(&mut self, state: Arc<SharedState>) {
        if self.video_codec == VideoCodec::H264 {
            if let Some(level) = self.h264_level {
                state.set_video_receive_level(&self.id, level);
                self.video_limit_owner = Some(state);
            }
        }
    }

    /// Write a video RTP packet from GStreamer into str0m.
    pub fn write_video_rtp(&mut self, rtp_data: &[u8]) -> Result<(), WebRTCError> {
        let mid = match self.video_mid {
            Some(mid) => mid,
            None => return Ok(()), // Not yet negotiated
        };

        if rtp_data.len() < 12 {
            return Ok(()); // Too small
        }

        // Use the negotiated PT from SDP, not the GStreamer-assigned one.
        // GStreamer uses PT 96 by default for H.264, but str0m may have
        // mapped PT 96 to VP8 — we must use the actual H.264 PT from SDP.
        let pt = match self.video_pt {
            Some(pt) => pt,
            None => return Ok(()),
        };
        let marker = rtp_util::is_marker_set(rtp_data);
        let source_timestamp = rtp_util::get_timestamp(rtp_data).unwrap_or(0);
        let source = rtp_util::get_ssrc(rtp_data).unwrap_or(0);
        let header_len = rtp_util::header_length(rtp_data).unwrap_or(12);
        let payload = if rtp_data.len() > header_len {
            rtp_data[header_len..].to_vec()
        } else {
            return Ok(());
        };

        if self.video_codec == VideoCodec::H264 {
            if self.video_clock.source != Some(source) {
                self.h264_ready = false;
            }
            // New sessions may subscribe while the common pipeline is being
            // resized for their receive limit. Wait for a compatible SPS instead
            // of feeding old, higher-level frames into the browser decoder.
            if payload[0] & 0x1f == 7 {
                self.h264_ready = payload.len() >= 4
                    && constrained_baseline(u32::from_be_bytes([
                        0, payload[1], payload[2], payload[3],
                    ]))
                    && self.h264_level.is_some_and(|level| payload[3] <= level);
                if !self.h264_ready {
                    warn!("Session {} waiting for compatible H.264 SPS", self.id);
                }
            }
            if !self.h264_ready {
                return Ok(());
            }
        }

        let timestamp = self
            .video_clock
            .map(source, source_timestamp, Instant::now());
        let seq = SeqNo::from(self.video_seq);
        self.video_seq += 1;
        self.video_bytes += rtp_data.len() as u64;

        if let Some(stream_tx) = self.rtc.direct_api().stream_tx_by_mid(mid, None) {
            let result = stream_tx.write_rtp(
                pt,
                seq,
                timestamp,
                Instant::now(),
                marker,
                // str0m writes only the extensions negotiated for this MID.
                ExtensionValues {
                    play_delay_min: Some(MediaTime::from_hundredths(0)),
                    play_delay_max: Some(MediaTime::from_hundredths(0)),
                    ..Default::default()
                },
                true, // nackable
                payload,
            );
            if self.video_seq == 1 {
                info!(
                    "Session {} first write_rtp pt={:?} ok={}",
                    self.id,
                    pt,
                    result.is_ok()
                );
            }
            result.map_err(|error| WebRTCError::MediaError(error.to_string()))?;
        } else if self.video_seq == 1 {
            warn!(
                "Session {} stream_tx_by_mid({:?}) returned None",
                self.id, mid
            );
        }

        Ok(())
    }

    /// Write live Opus supplied directly by library callers without a capture time.
    #[allow(
        dead_code,
        reason = "The server binary uses the timestamped packet path"
    )]
    pub fn write_audio_rtp(&mut self, opus_data: &[u8], timestamp: u32) -> Result<(), WebRTCError> {
        self.write_audio_rtp_at(opus_data.to_vec(), timestamp, Instant::now())
    }

    fn send_audio_packet(&mut self, packet: AudioPacket) {
        let now = Instant::now();
        if !self.connected
            || !packet.is_fresh(now)
            || self.output.audio_blocked(now)
            || self.pacer.as_ref().is_some_and(|p| p.audio_stalled(now))
        {
            return;
        }
        let _ = self.write_audio_rtp_at(packet.data, packet.timestamp, packet.captured);
    }

    fn write_audio_rtp_at(
        &mut self,
        data: Vec<u8>,
        timestamp: u32,
        captured: Instant,
    ) -> Result<(), WebRTCError> {
        let (Some(mid), Some(pt)) = (self.audio_mid, self.audio_pt) else {
            return Ok(());
        };
        // Only sent packets consume sequence numbers. A drop leaves a gap
        // in the capture clock, including in the RTCP sender report mapping.
        if let Some(stream_tx) = self.rtc.direct_api().stream_tx_by_mid(mid, None) {
            let seq_no = SeqNo::from(self.audio_seq);
            stream_tx
                .write_rtp(
                    pt,
                    seq_no,
                    timestamp,
                    captured,
                    false, // continuous audio stream, no silence suppression
                    str0m::rtp::ExtensionValues::default(),
                    false, // not nackable for audio
                    data,
                )
                .map_err(|error| WebRTCError::MediaError(error.to_string()))?;
            self.audio_seq += 1;
        }
        Ok(())
    }

    /// Send a text message through the DataChannel.
    pub fn send_datachannel_text(&mut self, text: &str) -> Result<bool, WebRTCError> {
        let dc_id = match self.dc_id {
            Some(id) => id,
            None => {
                return Err(WebRTCError::DataChannelError(
                    "DataChannel not open".to_string(),
                ))
            }
        };

        if let Some(mut channel) = self.rtc.channel(dc_id) {
            return channel
                .write(false, text.as_bytes())
                .map_err(|e| WebRTCError::DataChannelError(format!("DC write failed: {}", e)));
        }

        Ok(false)
    }

    fn datachannel_writable(&mut self) -> bool {
        self.dc_id
            .and_then(|id| self.rtc.channel(id))
            .is_some_and(|mut channel| channel.buffered_amount() < 256 * 1024)
    }

    fn log_video(&self, shared: &SharedState, kbps: u32) {
        let (blocked, skipped, dropped) = {
            let mut connections = shared.connections.lock().unwrap();
            let Some(sender) = connections.get_mut(&self.id).and_then(|c| c.video.as_mut()) else {
                return;
            };
            (
                sender.blocked(),
                std::mem::take(&mut sender.skipped),
                std::mem::take(&mut sender.dropped),
            )
        };
        let pacer = self.pacer.as_ref();
        debug!(
            "Session {} video flight_bytes={} rtt_ms={} min_rtt_ms={} limit_kbps={:?} kbps={} bandwidth_kbps={} local_bytes={} blocked={} skipped={} dropped={}",
            self.id,
            pacer.map_or(0, |p| p.flight(self.output.bytes)),
            pacer.and_then(Pacer::last_rtt).unwrap_or_default().as_millis(),
            pacer.map_or(0, |p| p.min_rtt().as_millis()),
            pacer.and_then(Pacer::limit),
            kbps,
            pacer.map_or(0, Pacer::bandwidth),
            self.output.len(),
            blocked,
            skipped,
            dropped,
        );
    }
}

impl Drop for RtcSession {
    fn drop(&mut self) {
        if let Some(state) = self.video_limit_owner.take() {
            state.remove_video_receive_level(&self.id);
        }
    }
}

fn negotiated_payload(rtc: &Rtc, mid: Mid, codec: str0m::format::Codec) -> Option<Pt> {
    let media = rtc.media(mid)?;
    media.remote_pts().iter().copied().find(|pt| {
        rtc.codec_config()
            .params()
            .iter()
            .any(|p| p.pt() == *pt && p.spec().codec == codec)
    })
}

#[cfg(test)]
mod video_tests {
    use super::*;
    use str0m::media::Direction;

    fn offer_at_pt(profile: u32, packetization: bool, pt: u8) -> (String, Mid) {
        let mut builder = Rtc::builder().clear_codecs().enable_opus(true);
        builder
            .codec_config()
            .add_h264(pt.into(), Some((pt + 1).into()), packetization, profile);
        let mut rtc = builder.build(Instant::now());
        let mut changes = rtc.sdp_api();
        let mid = changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        changes.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        let (offer, _) = changes.apply().unwrap();
        (offer.to_sdp_string(), mid)
    }

    fn offer(profile: u32, packetization: bool) -> (String, Mid) {
        offer_at_pt(profile, packetization, 96)
    }

    #[test]
    fn answer_prefers_active_and_respects_explicit_dtls_roles() {
        let (offer, _) = offer(0x42e01f, true);
        for (remote, local) in [
            ("actpass", "active"),
            ("passive", "active"),
            ("active", "passive"),
        ] {
            let sdp = offer.replace("setup:actpass", &format!("setup:{remote}"));
            let mut session = RtcSession::new("setup".into(), VideoCodec::H264, &sdp);
            let answer = session.accept_offer(&sdp).unwrap();
            assert!(!answer.contains("a=ice-lite"), "{answer}");
            assert_eq!(answer.matches("a=setup:").count(), 2);
            assert_eq!(answer.matches(&format!("a=setup:{local}")).count(), 2);
        }
    }

    // str0m's full agent normally checks first and nominates later. Model
    // Chrome by nominating on the very first check, keeping its transaction.
    fn nominate_first_check(packet: &mut net::Transmit, password: &str) {
        use str0m::ice::{StunMessage, StunMessageBuilder};
        let check = StunMessage::parse(&packet.contents).unwrap();
        let request = StunMessageBuilder::new()
            .binding()
            .request()
            .username(check.username().unwrap())
            .prio(check.prio().unwrap())
            .ice_controlling(check.ice_controlling().unwrap())
            .use_candidate()
            .build(check.trans_id());
        let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
        let mut buf = vec![0; 1500];
        let len = request
            .to_bytes(Some(password.as_bytes()), &mut buf, |key, data| {
                hmac.sha1_hmac(key, data)
            })
            .unwrap();
        buf.truncate(len);
        packet.contents = buf.into();
    }

    #[test]
    fn first_nomination_starts_dtls_and_carries_video_and_control() {
        use str0m::change::SdpAnswer;
        let mut peer = Rtc::builder().set_rtp_mode(true).build(Instant::now());
        let local = Candidate::builder()
            .tcp()
            .host("127.0.0.1:9000".parse().unwrap())
            .tcptype(net::TcpType::Active)
            .build()
            .unwrap();
        peer.add_local_candidate(local);
        let mut changes = peer.sdp_api();
        changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let channel = changes.add_channel("input".into());
        let (offer, pending) = changes.apply().unwrap();
        let sdp = offer.to_sdp_string();
        let mut session = RtcSession::new("peer".into(), VideoCodec::VP8, &sdp);
        session
            .add_local_tcp_candidate("127.0.0.1:9001".parse().unwrap())
            .unwrap();
        let answer = session.accept_offer(&sdp).unwrap();
        peer.sdp_api()
            .accept_answer(pending, SdpAnswer::from_sdp_string(&answer).unwrap())
            .unwrap();
        let password = session.rtc.direct_api().local_ice_credentials().pass;

        let mut now = Instant::now();
        let mut first = true;
        let mut hello = false;
        let mut control = false;
        let mut video = false;
        for _ in 0..500 {
            // Drain each side's whole flight before processing replies.
            for server in [false, true] {
                let (sender, receiver) = if server {
                    (&mut session.rtc, &mut peer)
                } else {
                    (&mut peer, &mut session.rtc)
                };
                sender.handle_input(Input::Timeout(now)).unwrap();
                loop {
                    match sender.poll_output().unwrap() {
                        Output::Timeout(_) => break,
                        Output::Transmit(mut packet) => {
                            if first {
                                assert!(!server);
                                nominate_first_check(&mut packet, &password);
                                first = false;
                            }
                            if server && packet.contents[0] == 22 {
                                hello = true;
                            }
                            receiver
                                .handle_input(Input::Receive(now, (&packet).try_into().unwrap()))
                                .unwrap();
                        }
                        Output::Event(Event::ChannelOpen(id, label)) => {
                            assert_eq!(label, "input");
                            assert_eq!(
                                sender.direct_api().sctp_stream_id_by_channel_id(id),
                                Some(1)
                            );
                            if !server {
                                assert_eq!(id, channel);
                                assert!(sender
                                    .channel(id)
                                    .unwrap()
                                    .write(false, b"click")
                                    .unwrap());
                            }
                        }
                        Output::Event(Event::ChannelData(data)) => {
                            assert!(server);
                            assert_eq!(data.data, b"click");
                            control = true;
                        }
                        Output::Event(Event::RtpPacket(packet)) => {
                            assert!(!server);
                            assert_eq!(packet.payload, [0x10, 0x01]);
                            video = true;
                        }
                        _ => {}
                    }
                }
            }
            assert!(first || hello, "no ClientHello on first nomination");
            if session.rtc.is_connected() && session.video_seq == 0 {
                session
                    .write_video_rtp(&[0x80, 0xe0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0x10, 1])
                    .unwrap();
            }
            if control && video {
                return;
            }
            now += Duration::from_millis(5);
        }
        panic!("handshake timed out: hello={hello} control={control} video={video}");
    }

    #[test]
    fn session_skips_stale_audio_without_gating_fresh_audio_on_video() {
        let (sdp, _) = offer(0x42e01f, true);
        let mut session = RtcSession::new("audio".into(), VideoCodec::H264, &sdp);
        session.accept_offer(&sdp).unwrap();
        session.connected = true;
        session.pacer = Some(Pacer::default());
        session.output.bytes = 64 * 1024;
        assert!(
            session
                .video_feedback(Instant::now(), 1500, 1000, false)
                .blocked
        );
        let packet = |timestamp, age| AudioPacket {
            data: vec![0xf8, 0xff, 0xfe],
            timestamp,
            captured: Instant::now() - Duration::from_millis(age),
        };
        session.send_audio_packet(packet(0, 201));
        assert_eq!(session.audio_seq, 0);
        session.send_audio_packet(packet(960, 20));
        assert_eq!(session.audio_seq, 1);
    }

    #[test]
    fn video_playout_delay_uses_only_the_offered_extension_id() {
        const URI: &str = "http://www.webrtc.org/experiments/rtp-hdrext/playout-delay";
        for id in [None, Some(5), Some(6)] {
            let (mut sdp, _) = offer(0x42e01f, true);
            if let Some(id) = id {
                // The peer can already use our preferred ID for MID.
                if id != 5 {
                    sdp = sdp.replace("a=extmap:4 ", "a=extmap:5 ");
                }
                let video = sdp.find("a=extmap:").unwrap();
                sdp.insert_str(video, &format!("a=extmap:{id} {URI}\r\n"));
            }
            let mut session = RtcSession::new("playout".into(), VideoCodec::H264, &sdp);
            let answer = session.accept_offer(&sdp).unwrap();
            let video = answer
                .split("m=video ")
                .nth(1)
                .unwrap()
                .split("\nm=")
                .next()
                .unwrap();
            let mut ids = std::collections::HashSet::new();
            for ext in video.lines().filter(|line| line.starts_with("a=extmap:")) {
                assert!(ids.insert(ext.split_whitespace().next().unwrap()));
                assert!(sdp.lines().any(|line| line == ext), "{ext}");
            }
            assert!(video.contains("urn:ietf:params:rtp-hdrext:sdes:mid"));
            assert_eq!(answer.matches(URI).count(), usize::from(id.is_some()));
            if let Some(id) = id {
                assert!(video.contains(&format!("a=extmap:{id} {URI}")));
            }
        }
    }

    #[test]
    fn constrained_baseline_only_uses_the_offered_pt_and_level() {
        for (profile, pt) in [(0x42e01f, 96), (0x42e02a, 102), (0x42e034, 108)] {
            let (sdp, mid) = offer_at_pt(profile, true, pt);
            let mut session = RtcSession::new("video-test".into(), VideoCodec::H264, &sdp);
            session
                .add_local_tcp_candidate("127.0.0.1:9999".parse().unwrap())
                .unwrap();
            let answer = session.accept_offer(&sdp).unwrap();
            assert!(answer.contains("m=video 9 "));
            assert_eq!(
                negotiated_payload(&session.rtc, mid, str0m::format::Codec::H264),
                Some(pt.into())
            );
            assert_eq!(
                negotiated_payload(&session.rtc, mid, str0m::format::Codec::Vp8),
                None
            );
            assert!(answer.contains(&format!("profile-level-id={profile:06x}")));
            assert!(!answer.contains("VP8/90000"));
            assert!(!answer.contains("H265/90000"));
        }
    }

    #[test]
    fn legacy_openh264_sps_passes_the_negotiated_profile_and_level_check() {
        let (sdp, _) = offer(0x42e01f, true);
        let mut session = RtcSession::new("openh264".into(), VideoCodec::H264, &sdp);
        let answer = session.accept_offer(&sdp).unwrap();
        assert!(answer.contains("profile-level-id=42e01f"));

        // RTP carries the EL 9 SPS without its Annex B start code.
        let mut rtp = vec![0x80, 96, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1];
        rtp.extend_from_slice(&[0x67, 0x42, 0xc0, 0x1e, 0x8c, 0x8d, 0x40, 0x50]);
        session.write_video_rtp(&rtp).unwrap();
        assert!(session.h264_ready);
        assert_eq!(session.video_seq, 1);

        for (flags, level) in [(0x80, 0x1e), (0xc0, 0x20)] {
            rtp[14] = flags;
            rtp[15] = level;
            session.write_video_rtp(&rtp).unwrap();
            assert!(!session.h264_ready);
            assert_eq!(session.video_seq, 1);
        }
    }

    #[test]
    fn uplink_sendonly_media_is_answered_receive_only() {
        // A browser offering camera/microphone uplink transceivers in addition
        // to the downstream screen lines: the answer must keep the downstream
        // lines send-only and accept the uplink lines as receive-only.
        // Distinct payload types, mirroring a real browser offer: duplicate
        // PTs across codecs are invalid SDP and only an artifact of str0m's
        // shared defaults.
        let mut builder = Rtc::builder()
            .clear_codecs()
            .enable_opus(true)
            .enable_vp8(true);
        builder
            .codec_config()
            .add_h264(120.into(), Some(121.into()), true, 0x42e01f);
        let mut rtc = builder.build(Instant::now());
        let mut changes = rtc.sdp_api();
        changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        changes.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        changes.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        changes.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let (offer, _) = changes.apply().unwrap();
        let sdp = offer.to_sdp_string();

        let mut session = RtcSession::new("uplink-test".into(), VideoCodec::H264, &sdp);
        session
            .add_local_tcp_candidate("127.0.0.1:9999".parse().unwrap())
            .unwrap();
        let answer = session.accept_offer(&sdp).unwrap();

        // Four media sections survive negotiation, none rejected.
        assert_eq!(answer.matches("m=video 9 ").count(), 2, "{answer}");
        assert_eq!(answer.matches("m=audio 9 ").count(), 2, "{answer}");
        // Two sections each direction; the server never receives on the
        // downstream lines and never sends on the uplink lines.
        assert_eq!(answer.matches("a=sendonly").count(), 2, "{answer}");
        assert_eq!(answer.matches("a=recvonly").count(), 2, "{answer}");
        // The uplink video section carries VP8, the browser's camera codec.
        assert!(answer.contains("VP8/90000"), "{answer}");
    }

    #[test]
    fn camera_does_not_satisfy_screen_codec_or_direction() {
        for (codec, direction) in [
            (VideoCodec::VP9, Direction::RecvOnly),
            (VideoCodec::AV1, Direction::RecvOnly),
            (VideoCodec::VP8, Direction::SendOnly),
            (VideoCodec::VP8, Direction::Inactive),
        ] {
            let mut peer = Rtc::builder()
                .clear_codecs()
                .enable_vp8(true)
                .build(Instant::now());
            let mut changes = peer.sdp_api();
            changes.add_media(MediaKind::Video, direction, None, None, None);
            changes.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
            let (offer, _) = changes.apply().unwrap();
            let sdp = offer.to_sdp_string();
            let mut session = RtcSession::new("missing-screen".into(), codec, &sdp);
            session
                .add_local_tcp_candidate("127.0.0.1:9999".parse().unwrap())
                .unwrap();
            assert!(session
                .accept_offer(&sdp)
                .unwrap_err()
                .to_string()
                .contains("IVNC_VIDEO_UNSUPPORTED"));
        }
    }

    #[test]
    fn sendrecv_screen_has_a_sender_and_inactive_media_cannot_replace_it() {
        let mut peer = Rtc::builder()
            .clear_codecs()
            .enable_vp8(true)
            .build(Instant::now());
        let mut changes = peer.sdp_api();
        let screen = changes.add_media(MediaKind::Video, Direction::SendRecv, None, None, None);
        changes.add_media(MediaKind::Video, Direction::Inactive, None, None, None);
        let (offer, _) = changes.apply().unwrap();
        let sdp = offer.to_sdp_string();
        let mut session = RtcSession::new("both".into(), VideoCodec::VP8, &sdp);
        session
            .add_local_tcp_candidate("127.0.0.1:9999".parse().unwrap())
            .unwrap();
        session.accept_offer(&sdp).unwrap();
        assert_eq!(session.video_mid, Some(screen));
        assert!(session.video_pt.is_some());
    }

    #[test]
    fn incompatible_profile_packetization_and_codec_are_explicit_errors() {
        for (profile, mode, codec) in [
            (0x64001f, true, VideoCodec::H264),
            (0x42e01f, false, VideoCodec::H264),
            (0x42e01f, true, VideoCodec::VP8),
        ] {
            let (sdp, _) = offer(profile, mode);
            let mut session = RtcSession::new("rejected-video".into(), codec, &sdp);
            session
                .add_local_tcp_candidate("127.0.0.1:9999".parse().unwrap())
                .unwrap();
            assert!(session
                .accept_offer(&sdp)
                .unwrap_err()
                .to_string()
                .contains("IVNC_VIDEO_UNSUPPORTED"));
        }
    }

    #[test]
    fn startup_limits_media_until_the_input_channel_can_announce() {
        let negotiate = |channel| {
            let mut peer = Rtc::builder()
                .clear_codecs()
                .enable_vp8(true)
                .build(Instant::now());
            let mut changes = peer.sdp_api();
            changes.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            if channel {
                changes.add_channel("input".to_string());
            }
            let sdp = changes.apply().unwrap().0.to_sdp_string();
            let mut session = RtcSession::new("test".into(), VideoCodec::VP8, &sdp);
            session.accept_offer(&sdp).unwrap();
            session
        };
        let now = Instant::now();
        let feedback = |session: &RtcSession, at| session.video_feedback(at, 8000, 1000, false);
        assert_eq!(feedback(&negotiate(false), now), Feedback::default());
        let mut session = negotiate(true);
        assert_eq!(feedback(&session, now).limit, Some(1500));
        assert!(!feedback(&session, now).blocked);
        session.video_bytes = 32_000;
        session.output.bytes = 32_500;
        let open = now + Duration::from_secs(5);
        assert!(feedback(&session, open).blocked);
        session.startup = Startup::Opened(open);
        assert!(feedback(&session, open).blocked);
        let later = open + Duration::from_secs(1);
        assert_eq!(feedback(&session, later), Feedback::default());
        session.pacer = Some(Pacer::default());
        assert!(session.video_feedback(later, 1500, 1000, false).blocked);
    }

    #[test]
    fn active_viewer_has_priority_until_input_expires() {
        use crate::config::{ui::UiConfig, Config};
        let config = Config::default();
        let state = SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            mpsc::unbounded_channel().0,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        );
        for (id, limit) in [("driver", None), ("guest", Some(1500))] {
            state.add_connection(
                id.into(),
                "127.0.0.1".into(),
                tokio::sync::oneshot::channel().0,
            );
            let mut video = VideoSender::new(mpsc::channel(2).0);
            video.feedback.limit = limit;
            state.connections.lock().unwrap().get_mut(id).unwrap().video = Some(video);
        }
        state.record_connection_input_activity("driver", true);
        assert_eq!(state.video_plan(8000).kbps, 8000);
        state
            .connections
            .lock()
            .unwrap()
            .get_mut("driver")
            .unwrap()
            .last_client_input_ms = now_millis() - 30_001;
        assert_eq!(state.video_plan(8000).kbps, 1500);
        state.update_connection_client_activity("guest", r#"{"visible":false}"#);
        assert_eq!(state.video_plan(8000).kbps, 8000);
        state.update_connection_client_activity("guest", r#"{"visible":true,"preview":true}"#);
        assert_eq!(state.video_plan(8000).kbps, 8000);
    }

    #[test]
    fn common_output_restores_requested_size_when_a_limited_session_drops() {
        use crate::config::{ui::UiConfig, Config};
        let mut config = Config::default();
        config.display.width = 1920;
        config.display.height = 1080;
        config.encoding.target_fps = 60;
        config.webrtc.video_bitrate = 8000;
        let (input, _) = tokio::sync::mpsc::unbounded_channel();
        let state = Arc::new(SharedState::new(
            config.clone(),
            UiConfig::from_env(&config),
            input,
            Arc::new(RuntimeSettings::new(&config)),
            None,
            None,
        ));
        let (sdp, _) = offer(0x42e034, true);
        let mut high = RtcSession::new("high".into(), VideoCodec::H264, &sdp);
        high.register_video_limit(state.clone());
        assert_eq!(state.video_parameters(1920, 1080), (1920, 1080, 60, 8000));
        let (sdp, _) = offer(0x42e01f, true);
        let mut low = RtcSession::new("pending-low".into(), VideoCodec::H264, &sdp);
        low.register_video_limit(state.clone());
        let (w, h, fps, _) = state.video_parameters(1920, 1080);
        assert!(super::super::video_format::h264_level(31)
            .unwrap()
            .fits(w, h, fps));
        assert!(w < 1920 && h < 1080);
        assert_eq!(state.display_size(), (1920, 1080));
        drop(low); // Includes pending sessions that never finish connecting.
        assert_eq!(state.video_parameters(1920, 1080), (1920, 1080, 60, 8000));
        drop(high);
        assert_eq!(state.video_receive_level().id, 52);
    }
}

/// Drive a single RtcSession's event loop over a TCP connection.
///
/// This function runs as a tokio task for each connected peer.
/// It handles:
/// - TCP read → RFC 4571 decode → str0m handle_input
/// - str0m poll_output → RFC 4571 encode → TCP write
/// - RTP broadcast → str0m write_rtp (video)
/// - Audio broadcast → str0m write_rtp (audio)
/// - Text broadcast → DataChannel write
/// - DataChannel events → input_tx

pub async fn drive_session(
    mut session: RtcSession,
    mut tcp_stream: TcpStream,
    peer_addr: SocketAddr,
    local_addr: SocketAddr,
    shared_state: Arc<SharedState>,
    input_tx: mpsc::UnboundedSender<InputEventData>,
    upload_handler: FileUploadHandler,
    clipboard: Arc<Mutex<ClipboardReceiver>>,
    runtime_settings: Arc<RuntimeSettings>,
    initial_buffer: Vec<u8>,
    mut shutdown_rx: tokio::sync::oneshot::Receiver<()>,
    auth: crate::web::auth::AuthContext,
) {
    let session_id = session.id.clone();
    info!(
        "Session {} drive loop started (peer: {})",
        session_id, peer_addr
    );

    // Disable Nagle's algorithm for low-latency RTP delivery
    if let Err(e) = tcp_stream.set_nodelay(true) {
        warn!("Session {} failed to set TCP_NODELAY: {}", session_id, e);
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let low_water: u32 = 32 * 1024;
        // SAFETY: the socket and the u32 option value live through setsockopt.
        if unsafe {
            libc::setsockopt(
                tcp_stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NOTSENT_LOWAT,
                (&low_water as *const u32).cast(),
                std::mem::size_of_val(&low_water) as libc::socklen_t,
            )
        } != 0
        {
            debug!(
                "TCP_NOTSENT_LOWAT unavailable: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    let (mut reader, mut writer) = tcp_stream.split();
    let input_tx = HumanInputSender::new(input_tx, shared_state.human_input.clone());
    let last_pong = Arc::new(AtomicU64::new(now_millis()));
    let (paste_reply_tx, mut paste_reply_rx) = mpsc::unbounded_channel();
    let paste = Mutex::new(crate::clipboard::paste::PasteReceiver::new(
        shared_state.config.input.enable_clipboard,
        input_tx.clone(),
        paste_reply_tx.clone(),
    ));
    let text_commits = Mutex::new(crate::input::text_commit::TextCommitReceiver::new(
        input_tx.clone(),
        paste_reply_tx,
    ));
    let (uplink_tx, mut uplink_rx) = mpsc::channel(32);
    let (video_tx, mut rtp_rx) = mpsc::channel(2);
    let mut ctx = EventContext {
        video_tx: &video_tx,
        uplink_tx: &uplink_tx,
        input_tx: &input_tx,
        key_repeat: None,
        upload_handler,
        downloads: None,
        notifications: None,
        clipboard: &clipboard,
        runtime_settings: &runtime_settings,
        shared_state: &shared_state,
        last_pong: &last_pong,
        paste: &paste,
        text_commits: &text_commits,
    };

    let mut decoder = TcpFrameDecoder::new();
    if !initial_buffer.is_empty() {
        decoder.extend(&initial_buffer);
    }
    let mut buf = vec![0u8; 65535];

    // Use mpsc subscribers (reliable cross-thread wakeup, unlike broadcast)
    let mut video: Option<(QueuedFrame, usize)> = None;
    let mut feedback = Feedback::default();
    let mut audio_rx = shared_state.subscribe_audio_mpsc();
    let mut text_rx = shared_state.subscribe_text_mpsc();
    let mut pending_text: Option<(crate::web::shared::TextDelivery, usize)> = None;
    let mut pending_reply: Option<String> = None;
    let mut text_retry_at = Instant::now();

    let mut report_interval = tokio::time::interval(Duration::from_secs(1));
    report_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Keepalive settings
    let mut ping_interval = tokio::time::interval(Duration::from_secs(15));
    let pong_timeout = Duration::from_secs(45);

    let mut next_timeout = match drain_outputs(&mut session, &mut ctx) {
        Ok(t) => t,
        Err(e) => {
            error!("Session {} initial drain failed: {}", session_id, e);
            shared_state.remove_connection(&session_id);
            shared_state.decrement_webrtc_sessions();
            return;
        }
    };

    let auth_cancelled = auth.cancelled();
    tokio::pin!(auth_cancelled);
    loop {
        text_commits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .expire();
        let now = Instant::now();
        if session.output.stalled(now) {
            warn!("Session {} no TCP write progress for 10 s", session_id);
            break;
        }
        if session.connected
            && now_millis().saturating_sub(last_pong.load(Ordering::Relaxed))
                > pong_timeout.as_millis() as u64
        {
            warn!("Session {} pong timeout; closing connection", session_id);
            break;
        }
        let rate = *shared_state.video_rate.lock().unwrap();
        if let Some(pacer) = &mut session.pacer {
            pacer.expire(now);
        }
        let sending_recovery = video.as_ref().is_some_and(|(frame, _)| frame.recovery);
        let mut status = session.video_feedback(
            now,
            rate.kbps,
            shared_state.config.webrtc.video_bitrate_min,
            sending_recovery,
        );
        status.queued |= video.is_some();
        if status != feedback {
            if let Some(sender) = shared_state
                .connections
                .lock()
                .unwrap()
                .get_mut(&session_id)
                .and_then(|c| c.video.as_mut())
            {
                sender.feedback = status;
            }
            feedback = status;
        }
        let mut fatal = false;
        let mut frame_end = false;
        let mut recovery = false;
        let mut wake_at = next_timeout;
        if pending_reply.is_none() {
            pending_reply = ctx.upload_handler.next_reply(now);
            if let Some(at) = ctx.upload_handler.progress_at() {
                wake_at = wake_at.min(at);
            }
        }
        let can_send_text = (pending_text.is_some() || pending_reply.is_some())
            && session.output.len() < 64 * 1024
            && session.datachannel_writable();

        tokio::select! {

            _ = &mut auth_cancelled => {
                info!("Session {} authentication ended", session_id);
                break;
            }

            // Shutdown signal from disconnect handler
            _ = &mut shutdown_rx => {
                info!("Session {} received shutdown signal", session_id);
                break;
            }

            result = writer.write(session.output.chunk()), if session.output.len() > 0 => {
                match result {
                    Ok(0) => break,
                    Ok(n) => session.output.written(n),
                    Err(e) => {
                        warn!("Session {} TCP write error: {}", session_id, e);
                        break;
                    }
                }
                if video.is_none() || session.output.video_full() {
                    continue;
                }
            }

            result = reader.read(&mut buf) => {
                match result {
                    Ok(0) => {
                        info!("Session {} TCP connection closed", session_id);
                        break;
                    }
                    Ok(n) => {
                        decoder.extend(&buf[..n]);
                        loop {
                            match decoder.next_packet() {
                                Ok(Some(pkt)) => {
                                    let recv = net::Receive {
                                        proto: Protocol::Tcp,
                                        source: peer_addr,
                                        destination: local_addr,
                                        contents: match (&*pkt).try_into() {
                                            Ok(c) => c,
                                            Err(e) => {
                                                debug!("Session {} packet parse error: {}", session_id, e);
                                                continue;
                                            }
                                        },
                                    };
                                    if let Err(e) = session.rtc.handle_input(Input::Receive(Instant::now(), recv)) {
                                        warn!("Session {} handle_input error: {}", session_id, e);
                                        fatal = true;
                                        break;
                                    }
                                    // A TCP read can contain dozens of DTLS records. Drain
                                    // each one before feeding the next; otherwise str0m's
                                    // bounded DTLS receive queue overflows on clipboard bursts.
                                    if let Err(e) = drain_outputs(&mut session, &mut ctx) {
                                        warn!("Session {} input drain error: {}", session_id, e);
                                        fatal = true;
                                        break;
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    warn!("Session {} invalid RFC 4571 frame: {:?}", session_id, e);
                                    fatal = true;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        warn!("Session {} TCP read error: {}", session_id, e);
                        break;
                    }
                }
            }

            result = audio_rx.recv() => {
                let Some(pkt) = result else { break };
                // Keep draining even when video or the TCP writer is blocked.
                session.send_audio_packet(pkt);
            }

            _ = tokio::time::sleep_until(wake_at.into()) => {}

            _ = report_interval.tick() => {
                ctx.upload_handler.expire(Instant::now());
                if log::log_enabled!(log::Level::Debug) {
                    session.log_video(&shared_state, rate.kbps);
                }
                if let Some(pacer) = &session.pacer {
                    let delay = pacer.picture_delay(Instant::now()).map(|d| d.as_millis() as u64);
                    let report = serde_json::json!({
                        "delay_ms": delay, "kbps": rate.kbps, "reduced": rate.kbps < rate.target,
                        "input_ms": shared_state.uptime().as_millis()
                    });
                    let _ = session.send_datachannel_text(&format!("network,{report}"));
                }
            }

            // Hold each complete batch until every chunk is accepted. The
            // shared queue's byte permit remains owned throughout delivery.
            result = text_rx.recv(), if pending_text.is_none() => {
                match result {
                    Some(msg) => {
                        if session.connected && msg.messages.first().is_some_and(|m| for_session(m, &session_id)) {
                            pending_text = Some((msg, 0));
                        }
                    }
                    None => break,
                }
            }

            // Clipboard capabilities/results belong only to the requesting connection.
            Some(reply) = paste_reply_rx.recv(), if pending_reply.is_none() => {
                pending_reply = Some(reply);
            }

            _ = tokio::time::sleep_until(text_retry_at.into()),
                if can_send_text => {
                // The selected channel may have closed and been replaced
                // while a write was pending under backpressure.
                if ctx.notifications.is_none() {
                    if pending_reply.as_deref().is_some_and(|m| m.starts_with("notification,")) {
                        pending_reply = None;
                        continue;
                    }
                    if let Some((batch, 0)) = &mut pending_text {
                        crate::web::notifications::without_counts(&mut batch.messages);
                    }
                }
                let message = pending_reply.as_deref().or_else(|| {
                    pending_text.as_ref().map(|(batch, index)| batch.messages[*index].as_str())
                }).unwrap();
                match session.send_datachannel_text(message) {
                    Ok(true) => {
                        if pending_reply.take().is_none() {
                            let (batch, index) = pending_text.as_mut().unwrap();
                            *index += 1;
                            if *index == batch.messages.len() { pending_text = None; }
                        }
                        text_retry_at = Instant::now();
                    }
                    Ok(false) => text_retry_at = Instant::now() + Duration::from_millis(5),
                    Err(e) => {
                        warn!("Session {} control write error: {}", session_id, e);
                        fatal = true;
                    }
                }
            }

            Some(reply) = uplink_rx.recv(), if pending_reply.is_none() => {
                pending_reply = Some(reply);
            }

            reply = crate::web::notifications::notice(&mut ctx.notifications), if pending_reply.is_none() && ctx.notifications.is_some() => {
                pending_reply = Some(reply);
            }

            reply = crate::web::downloads::notice(&mut ctx.downloads), if pending_reply.is_none() && ctx.downloads.is_some() => {
                pending_reply = Some(reply);
            }

            // Keepalive ping
            _ = ping_interval.tick() => {
                if session.connected {
                    let _ = session.send_datachannel_text("ping");
                }
            }

            frame = rtp_rx.recv(), if video.is_none() && !session.output.video_full() && !feedback.blocked => {
                let Some(frame) = frame else { break };
                if session.connected {
                    video = Some((frame, 0));
                }
            }
        }

        // Start the frame on receive and refill on write progress. Between
        // batches the socket, audio and control events all get a turn.
        if !fatal && !session.output.video_full() {
            if let Some((frame, index)) = &mut video {
                let start = session.video_bytes;
                while *index < frame.packets.len() && session.video_bytes - start < 8 * 1024 {
                    if let Err(e) = session.write_video_rtp(&frame.packets[*index]) {
                        warn!("Session {} video write error: {}", session_id, e);
                        fatal = true;
                        break;
                    }
                    *index += 1;
                }
                if *index == frame.packets.len() {
                    frame_end = session.video_bytes != start;
                    recovery = frame_end && frame.recovery;
                    video = None;
                }
            }
        }

        if fatal {
            break;
        }
        // Timestamp queued RTP before polling the NullPacer. The probe must
        // follow the last SRTP packet in the RFC 4571 byte stream.
        match tick_and_drain(&mut session, &mut ctx) {
            Ok(t) => next_timeout = t,
            Err(e) => {
                warn!("Session {} drain error: {}", session_id, e);
                break;
            }
        }
        let now = Instant::now();
        if video.is_some() {
            continue;
        }
        let Some(pacer) = session.pacer.as_mut() else {
            continue;
        };
        if recovery {
            pacer.recovered(session.output.bytes);
        }
        if let Some(seq) = pacer.next_probe(now, frame_end) {
            if matches!(
                session.send_datachannel_text(&format!("probe,{seq}")),
                Ok(true)
            ) {
                session.pacer.as_mut().unwrap().sent(
                    now,
                    session.output.bytes,
                    session.video_bytes,
                );
                match tick_and_drain(&mut session, &mut ctx) {
                    Ok(t) => next_timeout = t,
                    Err(e) => {
                        warn!("Session {} probe drain error: {}", session_id, e);
                        break;
                    }
                }
            }
        }
    }

    info!("Session {} drive loop ended", session_id);
    paste.lock().unwrap_or_else(|e| e.into_inner()).cancel_all();
    shared_state.remove_connection(&session_id);
    shared_state.decrement_webrtc_sessions();
}

fn tick_and_drain(
    session: &mut RtcSession,
    ctx: &mut EventContext<'_>,
) -> Result<Instant, WebRTCError> {
    session
        .rtc
        .handle_input(Input::Timeout(Instant::now()))
        .map_err(|e| WebRTCError::ConnectionFailed(format!("timeout: {e}")))?;
    drain_outputs(session, ctx)
}

/// Drain all pending str0m outputs: transmit packets, handle events, get next timeout.
///
/// str0m's NullPacer emits one RTP packet per handle_timeout→poll_output cycle.
/// We loop: poll_output until Timeout, then re-trigger handle_input(Timeout) to
/// refresh the pacer's queue state, and poll again.  We stop when a cycle
/// produces no Transmit outputs (only Timeout).
fn drain_outputs(
    session: &mut RtcSession,
    ctx: &mut EventContext<'_>,
) -> Result<Instant, WebRTCError> {
    let mut next_timeout;
    let mut cycles = 0u32;
    const MAX_DRAIN_CYCLES: u32 = 512;

    loop {
        let mut had_transmit = false;

        // Inner loop: drain poll_output until Timeout
        loop {
            match session.rtc.poll_output() {
                Ok(Output::Transmit(t)) => {
                    had_transmit = true;
                    session.output.push(&t.contents)?;
                }
                Ok(Output::Event(event)) => {
                    handle_event(session, event, ctx);
                    if ctx.upload_handler.replies_full() {
                        return Err(WebRTCError::DataChannelError(
                            "Too many pending upload replies".into(),
                        ));
                    }
                }
                Ok(Output::Timeout(t)) => {
                    next_timeout = t;
                    break;
                }
                Err(e) => {
                    return Err(WebRTCError::ConnectionFailed(format!("poll_output: {}", e)));
                }
            }
        }

        cycles += 1;
        if !had_transmit || cycles >= MAX_DRAIN_CYCLES {
            break;
        }

        // Re-trigger timeout so the NullPacer refreshes its queue snapshot
        // and can emit the next queued packet.
        if let Err(e) = session.rtc.handle_input(Input::Timeout(Instant::now())) {
            warn!("Session {} drain re-trigger error: {}", session.id, e);
            break;
        }
    }

    Ok(next_timeout)
}

/// Context passed to event handlers so they can dispatch DataChannel messages.
struct EventContext<'a> {
    video_tx: &'a mpsc::Sender<QueuedFrame>,
    uplink_tx: &'a mpsc::Sender<String>,
    input_tx: &'a HumanInputSender,
    key_repeat: Option<RepeatClock>,
    upload_handler: FileUploadHandler,
    downloads: Option<crate::web::downloads::Notices>,
    notifications: Option<crate::web::notifications::Subscription>,
    clipboard: &'a Arc<Mutex<ClipboardReceiver>>,
    runtime_settings: &'a Arc<RuntimeSettings>,
    shared_state: &'a Arc<SharedState>,
    last_pong: &'a Arc<AtomicU64>,
    paste: &'a Mutex<crate::clipboard::paste::PasteReceiver>,
    text_commits: &'a Mutex<crate::input::text_commit::TextCommitReceiver>,
}

/// Handle a str0m event.
fn handle_event(session: &mut RtcSession, event: Event, ctx: &mut EventContext) {
    match event {
        Event::Connected => {
            session.connected = true;
            let mut sender = VideoSender::new(ctx.video_tx.clone());
            sender.feedback = session.video_feedback(
                Instant::now(),
                ctx.shared_state.video_rate.lock().unwrap().kbps,
                ctx.shared_state.config.webrtc.video_bitrate_min,
                false,
            );
            if let Some(c) = ctx
                .shared_state
                .connections
                .lock()
                .unwrap()
                .get_mut(&session.id)
            {
                c.video = Some(sender);
            }
            ctx.shared_state.request_keyframe();
            info!("Session {} WebRTC connected", session.id);
        }

        // MIDs and directions were bound atomically while accepting the offer.
        Event::MediaAdded(_) => {}

        Event::IceConnectionStateChange(state) => {
            info!("Session {} ICE state: {:?}", session.id, state);
            if state == IceConnectionState::Disconnected {
                session.connected = false;
                ctx.notifications = None;
                ctx.upload_handler.disconnect();
                session.uplink.cancel();
            }
        }

        Event::ChannelOpen(id, label) => {
            // File upload's auxiliary channel must not steal clipboard replies.
            if label != "data" && session.dc_id.is_none() {
                session.dc_id = Some(id);
                ctx.downloads = ctx.shared_state.downloads.subscribe(ctx.shared_state);
                ctx.notifications = crate::web::notifications::Subscription::open(
                    ctx.shared_state,
                    &session.id,
                    &label,
                );
                session.startup = Startup::Opened(Instant::now());
            }
            info!(
                "Session {} DataChannel '{}' opened (id={:?})",
                session.id, label, id
            );
            ctx.shared_state
                .datachannel_open_count
                .fetch_add(1, Ordering::Relaxed);
        }

        Event::ChannelData(data) => {
            handle_datachannel_data(session, data, ctx);
        }

        Event::ChannelClose(id) => {
            if session.dc_id == Some(id) {
                ctx.upload_handler.disconnect();
                ctx.paste
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cancel_all();
                ctx.shared_state
                    .release_connection_input(&session.id, false);
                ctx.key_repeat = None;
                session.uplink.cancel();
                session.dc_id = None;
                ctx.downloads = None;
                ctx.notifications = None;
                session.pacer = None;
                session.startup = Startup::Local;
            }
            info!("Session {} DataChannel closed (id={:?})", session.id, id);
        }

        Event::KeyframeRequest(_) => {
            ctx.shared_state.request_keyframe();
        }

        Event::RtpPacket(packet) => {
            if session.connected && session.dc_id.is_some() {
                if let Some(stream) = session.rtc.direct_api().stream_rx(&packet.header.ssrc) {
                    if session.uplink.handle_rtp(stream.mid(), packet) {
                        stream.request_keyframe(str0m::media::KeyframeRequestKind::Pli);
                    }
                }
            }
        }

        _ => {
            debug!("Session {} unhandled event: {:?}", session.id, event);
        }
    }
}

// The control broadcast is shared, but an administrator names just one viewer.
fn for_session(text: &str, id: &str) -> bool {
    text.strip_prefix("force_disconnect,")
        .is_none_or(|target| target == id)
}

// The browser cannot withdraw input already in SCTP/TCP at the start of a
// blackout. It advances our last sample by the elapsed time on its own
// monotonic clock. A small lead from clock drift counts as zero delay.
fn fresh_input(payload: &str, now_ms: u128) -> Option<&str> {
    let (stamp, text) = payload.split_once(',')?;
    (now_ms.saturating_sub(stamp.parse().ok()?) < 3500).then_some(text)
}

#[test]
fn delayed_input_and_targeted_disconnect() {
    assert_eq!(fresh_input("1000,i,5,b,1", 4200), Some("i,5,b,1"));
    assert_eq!(fresh_input("1000,kd,97", 4500), None);
    assert_eq!(fresh_input("1000,ti,{}", 21000), None);
    assert_eq!(fresh_input("1003,t,hi", 1000), Some("t,hi"));
    assert_eq!(fresh_input("1000,kd,97", 4499), Some("kd,97"));
    assert_eq!(fresh_input("bad,kd,97", 1000), None);
    assert!(for_session("force_disconnect,one", "one"));
    assert!(!for_session("force_disconnect,one", "two"));
    assert!(for_session("stats,{}", "two"));
}

/// Handle incoming DataChannel data — reuses the existing input parsing logic.
fn handle_datachannel_data(session: &mut RtcSession, data: ChannelData, ctx: &mut EventContext) {
    if data.binary {
        // Only legacy chunks may arrive over an auxiliary channel.
        if session.dc_id == Some(data.id) || data.data.first() == Some(&1) {
            ctx.upload_handler.handle_binary(&data.data);
        }
        return;
    }

    let text = match std::str::from_utf8(&data.data) {
        Ok(t) => t,
        Err(e) => {
            debug!("Session {} DC invalid UTF-8: {}", session.id, e);
            return;
        }
    };

    let text = if let Some(payload) = text.strip_prefix("live,") {
        if session.dc_id != Some(data.id) {
            return;
        }
        let Some(fresh) = fresh_input(payload, ctx.shared_state.uptime().as_millis()) else {
            ctx.input_tx.reset_button_mask();
            ctx.shared_state
                .release_connection_input(&session.id, false);
            return;
        };
        fresh
    } else {
        text
    };
    if text == "_probe,1" {
        if session.dc_id == Some(data.id) {
            session.pacer.get_or_insert_with(Pacer::default);
        }
        return;
    }
    if let Some(seq) = text.strip_prefix("_echo,") {
        if session.dc_id == Some(data.id) {
            if let (Some(pacer), Ok(seq)) = (&mut session.pacer, seq.parse::<u32>()) {
                let rate = *ctx.shared_state.video_rate.lock().unwrap();
                pacer.echo(
                    seq,
                    Instant::now(),
                    rate,
                    ctx.shared_state.config.webrtc.video_bitrate_min,
                );
            }
        }
        return;
    }

    if let Some(payload) = text.strip_prefix("notification,") {
        if session.connected && session.dc_id == Some(data.id) {
            if let Some(sub) = &ctx.notifications {
                sub.control(payload);
            }
        }
        return;
    }

    if let Some(payload) = text.strip_prefix("uplink,") {
        if session.connected && session.dc_id == Some(data.id) {
            session.uplink.control(payload, ctx.uplink_tx);
        }
        return;
    }

    if text.starts_with("pong") {
        ctx.last_pong.store(now_millis(), Ordering::Relaxed);
        return;
    }

    if let Some(payload) = text.strip_prefix("paste,") {
        if session.dc_id == Some(data.id)
            && ctx
                .paste
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .allow_binary(ctx.shared_state.runtime_settings.binary_clipboard_enabled())
                .handle_payload(payload)
        {
            ctx.shared_state
                .record_connection_input_activity(&session.id, false);
        }
        return;
    }

    if ctx
        .text_commits
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handle(text)
    {
        ctx.shared_state
            .record_connection_input_activity(&session.id, false);
        return;
    }

    if let Some(payload) = text.strip_prefix("upload,") {
        if session.dc_id == Some(data.id) {
            ctx.upload_handler.control(payload);
        }
        return;
    }
    if text.starts_with("FILE_UPLOAD_") {
        ctx.upload_handler.legacy_control(text);
        return;
    }
    if ctx
        .clipboard
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .handle_message(text)
    {
        return;
    }
    if ctx.shared_state.handle_command_message(text) {
        return;
    }
    if text.starts_with("SETTINGS,") {
        let payload = text.trim_start_matches("SETTINGS,");
        ctx.runtime_settings.apply_settings_json(payload);
        return;
    }
    if text.starts_with("_client_info,") {
        let payload = text.trim_start_matches("_client_info,");
        ctx.shared_state
            .update_connection_client_info(&session.id, payload);
        return;
    }
    if text.starts_with("_client_activity,") {
        let payload = text.trim_start_matches("_client_activity,");
        ctx.shared_state
            .update_connection_client_activity(&session.id, payload);
        return;
    }
    if ctx.runtime_settings.handle_simple_message(text) {
        return;
    }
    if text == "kr" {
        ctx.input_tx.reset_button_mask();
        ctx.shared_state.release_connection_input(&session.id, true);
        return;
    }
    if text.starts_with("s,") || text.starts_with("SET_NATIVE_CURSOR_RENDERING,") {
        return;
    }
    if text == "_display,1" {
        let _ = session.send_datachannel_text(&ctx.shared_state.display_message());
        return;
    }
    if let Some(timestamp) = text.strip_prefix("_key_repeat,1,") {
        if session.dc_id == Some(data.id) && ctx.key_repeat.is_none() {
            ctx.key_repeat = RepeatClock::new(timestamp, Instant::now());
        }
        return;
    }
    if text == "_input,1" {
        let mut data = serde_json::json!({
            "scroll_pixels": 1, "input_ms": ctx.shared_state.uptime().as_millis()
        });
        if ctx.key_repeat.is_some() {
            data["key_repeat"] = 1.into();
        }
        let message = serde_json::json!({"type": "input_capabilities", "data": data});
        let _ = session.send_datachannel_text(&message.to_string());
        return;
    }
    if let Some(payload) = text.strip_prefix("krep,") {
        if session.dc_id == Some(data.id) {
            if let Some(event) = ctx
                .key_repeat
                .as_mut()
                .and_then(|clock| clock.event(payload, Instant::now()))
            {
                let _ = ctx.input_tx.send(event);
            }
        }
        return;
    }
    if let Some(viewport) = text.strip_prefix("_viewport,") {
        ctx.shared_state.report_viewport(&session.id, viewport);
        return;
    }
    if text.starts_with("r,") {
        // Both old resize messages and new viewport reports are hints only.
        // An untrusted viewer can never resize the shared compositor.
        return;
    }
    if text.starts_with("_arg_fps,") {
        if let Ok(fps) = text.trim_start_matches("_arg_fps,").parse::<u32>() {
            ctx.runtime_settings.set_target_fps(fps);
        }
        return;
    }
    if text.starts_with("_f,") {
        if let Ok(fps) = text.trim_start_matches("_f,").parse::<u32>() {
            ctx.shared_state.update_client_fps(fps);
        }
        return;
    }
    if text.starts_with("_l,") {
        if let Ok(latency) = text.trim_start_matches("_l,").parse::<u64>() {
            ctx.shared_state.update_client_latency(latency);
        }
        return;
    }
    if text.starts_with("_stats_video,") {
        ctx.shared_state
            .update_webrtc_stats("video", text.trim_start_matches("_stats_video,"));
        return;
    }
    if text.starts_with("_stats_audio,") {
        ctx.shared_state
            .update_webrtc_stats("audio", text.trim_start_matches("_stats_audio,"));
        return;
    }
    if let Some(value) = text.strip_prefix("focus-key,") {
        if let Ok(window_key) = uuid::Uuid::parse_str(value) {
            let event = InputEventData {
                event_type: InputEvent::WindowFocusStable,
                window_key: Some(window_key),
                ..Default::default()
            };
            let _ = ctx.input_tx.send(event);
        }
        return;
    }
    if text.starts_with("focus,") {
        if let Ok(window_id) = text.trim_start_matches("focus,").parse::<u32>() {
            let mut event = InputEventData::default();
            event.event_type = InputEvent::WindowFocus;
            event.window_id = window_id;
            let _ = ctx.input_tx.send(event);
        }
        return;
    }
    if text.starts_with("close,") {
        if let Ok(window_id) = text.trim_start_matches("close,").parse::<u32>() {
            let mut event = InputEventData::default();
            event.event_type = InputEvent::WindowClose;
            event.window_id = window_id;
            let _ = ctx.input_tx.send(event);
        }
        return;
    }

    // Fall through to input event parsing (mouse, keyboard, etc.)
    match InputDataChannel::parse_display_input(text, &ctx.shared_state.display.snapshot()) {
        Ok(mut event) => {
            if event.event_type == InputEvent::Keyboard {
                if session.dc_id != Some(data.id) {
                    return;
                }
                event.key_source = ctx.key_repeat.as_ref().map(|clock| clock.source);
            }
            let affects_seat = matches!(
                event.event_type,
                InputEvent::Keyboard | InputEvent::MouseMove | InputEvent::MouseButton
            );
            if event.event_type != InputEvent::Ping {
                ctx.shared_state
                    .record_connection_input_activity(&session.id, affects_seat);
            }
            let _ = ctx.input_tx.send(event);
        }
        Err(e) => {
            debug!("Session {} DC parse error: {}", session.id, e);
        }
    }
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
