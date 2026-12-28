//! RFC 4571 TCP framing for WebRTC media over TCP
//!
//! Each packet is prefixed with a 2-byte big-endian length header.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const WRITE_CHUNK: usize = 8 * 1024;
const MAX_BUFFER: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct OutputBuffer {
    pending: VecDeque<u8>,
    last_progress: Option<Instant>,
    pub bytes: u64,
}

impl OutputBuffer {
    pub fn push(&mut self, packet: &[u8]) -> Result<(), super::WebRTCError> {
        if self.pending.len() + 2 + packet.len() > MAX_BUFFER || packet.len() > MAX_RFC4571_FRAME {
            return Err(super::WebRTCError::ConnectionFailed(
                "TCP output buffer full".into(),
            ));
        }
        self.last_progress.get_or_insert_with(Instant::now);
        self.bytes += 2 + packet.len() as u64;
        self.pending.extend((packet.len() as u16).to_be_bytes());
        self.pending.extend(packet);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn chunk(&self) -> &[u8] {
        let data = self.pending.as_slices().0;
        &data[..data.len().min(WRITE_CHUNK)]
    }

    pub fn written(&mut self, len: usize) {
        self.pending.drain(..len);
        self.last_progress = (!self.pending.is_empty()).then(Instant::now);
    }

    pub fn video_full(&self) -> bool {
        self.len() >= 12 * 1024
    }

    pub fn video_blocked(&self, now: Instant) -> bool {
        // A single frame routinely crosses the watermark between two writes.
        self.video_full()
            && self
                .last_progress
                .is_some_and(|t| now - t >= Duration::from_millis(16))
    }

    pub fn audio_blocked(&self, now: Instant) -> bool {
        // Don't accumulate encrypted audio behind a stuck write. Once framed
        // it can no longer expire independently of the rest of the TCP stream.
        self.len() >= 32 * 1024
            || self
                .last_progress
                .is_some_and(|t| now - t >= crate::audio::AudioPacket::DURATION)
    }

    pub fn stalled(&self, now: Instant) -> bool {
        self.last_progress
            .is_some_and(|t| now - t >= Duration::from_secs(10))
    }
}

/// Maximum allowed RFC 4571 frame size (bytes).
/// DTLS records can be up to ~16KB, and SCTP messages carrying large
/// DataChannel payloads may exceed 4KB.  Use the full u16 range to
/// avoid spurious FrameTooLarge disconnects.
pub const MAX_RFC4571_FRAME: usize = 65535;

#[derive(Debug)]
pub enum TcpFrameError {
    FrameTooLarge(#[allow(dead_code)] usize),
    ZeroLength,
}

/// Stateful decoder for RFC 4571 framed TCP streams.
///
/// Handles partial reads across TCP segment boundaries.
pub struct TcpFrameDecoder {
    buf: Vec<u8>,
}

impl TcpFrameDecoder {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    /// Append received bytes to the internal buffer
    pub fn extend(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Extract the next complete packet, if available
    pub fn next_packet(&mut self) -> Result<Option<Vec<u8>>, TcpFrameError> {
        if self.buf.len() < 2 {
            return Ok(None);
        }
        let length = u16::from_be_bytes([self.buf[0], self.buf[1]]) as usize;
        if length == 0 {
            return Err(TcpFrameError::ZeroLength);
        }
        if length > MAX_RFC4571_FRAME {
            return Err(TcpFrameError::FrameTooLarge(length));
        }
        let total = 2 + length;
        if self.buf.len() < total {
            return Ok(None);
        }
        let pkt = self.buf[2..total].to_vec();
        self.buf.drain(..total);
        Ok(Some(pkt))
    }

    pub fn take_remaining(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_packet(packet: &[u8]) -> Vec<u8> {
        let mut out = OutputBuffer::default();
        out.push(packet).unwrap();
        out.pending.into()
    }

    #[test]
    fn a_transient_video_burst_stops_dequeue_but_not_encoding() {
        let mut out = OutputBuffer::default();
        out.push(&[0; 16 * 1024]).unwrap();
        let start = out.last_progress.unwrap();
        assert!(out.video_full());
        assert!(!out.video_blocked(start + Duration::from_millis(1)));
        assert!(out.video_blocked(start + Duration::from_millis(20)));
        out.written(WRITE_CHUNK);
        assert!(!out.video_full());
        assert!(!out.video_blocked(start + Duration::from_millis(40)));
    }

    #[test]
    fn a_stalled_write_blocks_audio_even_below_the_video_watermark() {
        let mut out = OutputBuffer::default();
        out.push(&[0; 320]).unwrap();
        let start = out.last_progress.unwrap();
        assert!(!out.audio_blocked(start));
        assert!(out.audio_blocked(start + Duration::from_millis(20)));
        assert!(!out.video_blocked(start + Duration::from_millis(20)));
        out.written(1);
        assert!(!out.audio_blocked(out.last_progress.unwrap()));
        out.push(&[0; 32 * 1024]).unwrap();
        assert!(out.audio_blocked(out.last_progress.unwrap()));
    }

    #[test]
    fn partial_writes_are_bounded_and_only_pending_bytes_time_out() {
        let mut out = OutputBuffer::default();
        let packet = vec![3; 1200];
        while out.push(&packet).is_ok() {}
        assert!(out.len() <= MAX_BUFFER);
        assert_eq!(out.chunk().len(), WRITE_CHUNK);
        let total = out.bytes;
        assert!(out.stalled(Instant::now() + Duration::from_secs(10)));
        out.written(1);
        assert!(!out.stalled(Instant::now()));
        assert_eq!(out.chunk()[0], 1200u16 as u8);
        while out.len() > 0 {
            out.written(out.chunk().len());
        }
        assert!(!out.stalled(Instant::now() + Duration::from_secs(60)));
        assert_eq!(out.bytes, total);
    }

    #[test]
    fn test_frame_roundtrip() {
        let data = b"hello world";
        let framed = frame_packet(data);
        assert_eq!(framed.len(), 2 + data.len());
        assert_eq!(&framed[0..2], &(data.len() as u16).to_be_bytes());

        let mut decoder = TcpFrameDecoder::new();
        decoder.extend(&framed);
        let decoded = decoder.next_packet().unwrap().unwrap();
        assert_eq!(decoded, data);
        assert!(decoder.next_packet().unwrap().is_none());
    }

    #[test]
    fn test_partial_reads() {
        let data = b"test packet";
        let framed = frame_packet(data);

        let mut decoder = TcpFrameDecoder::new();
        // Feed one byte at a time
        for &byte in &framed {
            decoder.extend(&[byte]);
        }
        let decoded = decoder.next_packet().unwrap().unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn test_multiple_packets() {
        let mut decoder = TcpFrameDecoder::new();
        let p1 = frame_packet(b"first");
        let p2 = frame_packet(b"second");
        let mut combined = p1;
        combined.extend_from_slice(&p2);
        decoder.extend(&combined);

        assert_eq!(decoder.next_packet().unwrap().unwrap(), b"first");
        assert_eq!(decoder.next_packet().unwrap().unwrap(), b"second");
        assert!(decoder.next_packet().unwrap().is_none());
    }

    #[test]
    fn test_take_remaining_clears_buffer() {
        let mut decoder = TcpFrameDecoder::new();
        decoder.extend(&[0x00, 0x05, b'h', b'e']);
        let remaining = decoder.take_remaining();
        assert_eq!(remaining, vec![0x00, 0x05, b'h', b'e']);
        assert!(decoder.next_packet().unwrap().is_none());
    }
}
