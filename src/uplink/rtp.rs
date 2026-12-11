//! Minimal RTP packet re-serialization for GStreamer depayloaders.
//!
//! str0m hands incoming media as parsed `RtpPacket` values (header + payload).
//! GStreamer's depayloader elements expect complete RTP packets, so the header
//! is rewritten here. Header extensions are intentionally dropped: depayloaders
//! ignore them and nothing in the decode chain consumes them.

/// Serialize a minimal 12-byte-header RTP packet (V=2, no extensions/CSRCs).
pub fn serialize_rtp(
    pt: u8,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    marker: bool,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + payload.len());
    out.push(0x80); // V=2, P=0, X=0, CC=0
    out.push((pt & 0x7f) | if marker { 0x80 } else { 0 });
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_rfc3550_header() {
        let pkt = serialize_rtp(111, 0x1234, 0xdeadbeef, 0x01020304, true, &[1, 2, 3]);
        assert_eq!(pkt.len(), 15);
        assert_eq!(pkt[0], 0x80);
        assert_eq!(pkt[1], 0x80 | 111);
        assert_eq!(&pkt[2..4], &[0x12, 0x34]);
        assert_eq!(&pkt[4..8], &0xdeadbeefu32.to_be_bytes());
        assert_eq!(&pkt[8..12], &0x01020304u32.to_be_bytes());
        assert_eq!(&pkt[12..], &[1, 2, 3]);
    }
}
