//! Keep raw bytes, and only interpret the prefix that falls out of the ring.
use std::collections::{BTreeSet, VecDeque};

const CAPACITY: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct History {
    bytes: VecDeque<u8>,
    pub end: u64,
    head: Parser,
    skipping: bool,
}

impl History {
    pub fn start(&self) -> u64 {
        self.end - self.bytes.len() as u64
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.end += bytes.len() as u64;
        let excess = (self.bytes.len() + bytes.len()).saturating_sub(CAPACITY);
        let skip = excess.saturating_sub(self.bytes.len());
        self.discard(excess - skip);
        self.head.consume(&bytes[..skip]);
        self.bytes.extend(&bytes[skip..]);
        if self.skipping {
            self.align();
        }
    }

    fn discard(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let (a, b) = self.bytes.as_slices();
        let first = count.min(a.len());
        self.head.consume(&a[..first]);
        self.head.consume(&b[..count - first]);
        self.bytes.drain(..count);
    }

    // Only after a gap. A continuing renderer can resume even inside a sequence.
    fn align(&mut self) {
        while let Some(&byte) = self.bytes.front() {
            if self.head.ground() && byte & 0xc0 != 0x80 {
                break;
            }
            self.head.consume(&[byte]);
            self.bytes.pop_front();
        }
        // An unterminated control string can itself exceed the entire ring.
        self.skipping = !self.head.ground();
    }

    pub fn resume(&mut self, offset: u64) -> (u64, Option<String>) {
        if (self.start()..=self.end).contains(&offset) {
            return (offset, None);
        }
        self.align();
        (self.start(), Some(self.head.modes()))
    }

    // A renderer with no existing text does not need the whole ring. Parse
    // only the discarded prefix once and resume at a boundary valid there.
    pub fn recent(&self, limit: u64) -> (u64, Option<String>) {
        if self.start() == 0 && self.end <= limit {
            return (0, None);
        }
        let mut position = self.end.saturating_sub(limit).max(self.start());
        let mut parser = self.head.clone();
        let mut index = (position - self.start()) as usize;
        let (a, b) = self.bytes.as_slices();
        if index < a.len() {
            parser.consume(&a[..index]);
        } else {
            parser.consume(a);
            parser.consume(&b[..index - a.len()]);
        }
        index = (position - self.start()) as usize;
        while index < self.bytes.len() {
            let byte = self.bytes[index];
            if parser.ground() && byte & 0xc0 != 0x80 {
                break;
            }
            parser.consume(&[byte]);
            index += 1;
        }
        position = self.start() + index as u64;
        (position, Some(parser.modes()))
    }

    pub fn frame(&self, offset: u64, len: usize) -> Vec<u8> {
        let from = (offset - self.start()) as usize;
        let mut frame = Vec::with_capacity(8 + len);
        frame.extend_from_slice(&(offset + len as u64).to_be_bytes());
        let (a, b) = self.bytes.as_slices();
        let end = from + len;
        frame.extend_from_slice(&a[from.min(a.len())..end.min(a.len())]);
        frame.extend_from_slice(&b[from.saturating_sub(a.len())..end.saturating_sub(a.len())]);
        frame
    }
}

#[derive(Clone, Default, PartialEq)]
enum Sequence {
    #[default]
    Ground,
    Escape,
    Intermediate,
    Csi,
    Osc,
    String,
}

#[derive(Clone, Default)]
struct Parser {
    sequence: Sequence,
    c2: bool,
    params: Vec<u8>,
    // Private modes that differ from a reset terminal, at the *head* of history.
    changed: BTreeSet<u16>,
}

impl Parser {
    fn ground(&self) -> bool {
        self.sequence == Sequence::Ground && !self.c2
    }

    fn consume(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.ground() {
                // UTF-8 encodes C1 control characters as C2 80..9F.
                let Some(i) = memchr::memchr2(0x1b, 0xc2, bytes) else {
                    break;
                };
                bytes = &bytes[i..];
            }
            let byte = bytes[0];
            bytes = &bytes[1..];
            if self.c2 {
                self.c2 = false;
                if (0x80..=0x9f).contains(&byte) {
                    self.sequence = Sequence::Escape;
                    self.advance(byte - 0x40);
                    continue;
                }
            }
            if byte == 0xc2 {
                self.c2 = true;
            } else {
                self.advance(byte);
            }
        }
    }

    fn advance(&mut self, byte: u8) {
        use Sequence::*;
        self.sequence = match (&self.sequence, byte) {
            (_, 0x18 | 0x1a) | (Osc, 7) => Ground,
            (_, 0x1b) => Escape,
            (String | Osc, _) | (_, 0..=0x1f | 0x7f) => return,
            (Escape, b'[') => {
                self.params.clear();
                Csi
            }
            (Escape, b']') => Osc,
            (Escape, b'P' | b'X' | b'^' | b'_') => String,
            (Escape | Intermediate, 0x20..=0x2f) => Intermediate,
            (Escape, b'c') => {
                self.changed.clear();
                Ground
            }
            (Escape, b'=' | b'>') => {
                self.set_mode(66, byte == b'=');
                Ground
            }
            (Csi, 0x20..=0x3f) => {
                if self.params.len() < 256 {
                    self.params.push(byte);
                }
                Csi
            }
            (Csi, b'h' | b'l') if self.params.starts_with(b"?") => {
                let params = std::mem::take(&mut self.params);
                for part in params[1..].split(|&b| b == b';') {
                    if let Ok(mode) = std::str::from_utf8(part).unwrap_or("").parse() {
                        self.set_mode(mode, byte == b'h');
                    }
                }
                self.params = params;
                Ground
            }
            (Csi, b'p') if self.params == b"!" => {
                self.changed.retain(|mode| {
                    matches!(
                        mode,
                        9 | 12 | 47 | 1000 | 1002 | 1003 | 1006 | 1016 | 1047 | 1049
                    )
                });
                Ground
            }
            _ => Ground,
        };
    }

    fn set_mode(&mut self, mode: u16, enabled: bool) {
        // These groups are mutually exclusive in xterm.
        let group: &[u16] = match mode {
            47 | 1047 | 1049 => &[47, 1047, 1049],
            9 | 1000 | 1002 | 1003 => &[9, 1000, 1002, 1003],
            1006 | 1016 => &[1006, 1016],
            1 | 6 | 7 | 12 | 25 | 45 | 66 | 1004 | 2004 | 2026 => &[mode],
            _ => return,
        };
        for m in group {
            self.changed.remove(m);
        }
        if enabled != matches!(mode, 7 | 12 | 25) {
            self.changed.insert(mode);
        }
    }

    fn modes(&self) -> String {
        self.changed
            .iter()
            .map(|mode| {
                let op = if matches!(mode, 7 | 12 | 25) {
                    'l'
                } else {
                    'h'
                };
                format!("\x1b[?{mode}{op}")
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truncated(prefix: &[u8], suffix: &[u8]) -> History {
        let mut h = History::default();
        for byte in prefix {
            h.push(&[*byte]);
        }
        h.push(suffix);
        h.push(&vec![b'x'; CAPACITY - suffix.len()]);
        assert_eq!(h.start(), prefix.len() as u64);
        h
    }

    #[test]
    fn gaps_skip_split_characters_and_controls_but_continuations_do_not() {
        for (prefix, tail) in [
            (&b"abc\xe4"[..], &b"\xb8\xad"[..]),
            (b"\x1b[1;", b"42m"),
            (b"\x1b(", b"B"),
            (b"\x1b]10;", b"?\x07"),
            (b"\x1bP$q", b"m\x1b\\"),
            (b"\x1b_", b"payload\x1b\\"),
            (b"\x1b]8;;url\x1b", b"\\"),
            (b"\xc2", b"\x9b?25l"),
        ] {
            let mut h = truncated(prefix, tail);
            let offset = h.start();
            assert_eq!(h.resume(offset), (offset, None));
            assert_eq!(&h.frame(offset, tail.len())[8..], tail);
            let (safe, modes) = h.resume(0);
            assert_eq!(safe, offset + tail.len() as u64);
            assert!(modes.is_some());
            assert_eq!(&h.frame(safe, 2)[8..], b"xx");
        }
    }

    #[test]
    fn modes_are_those_at_the_safe_boundary_even_with_later_changes() {
        let mut h = truncated(
            b"\x1b[?1;25;1000h\x1b[?1002;1006;2004h\x1b[?25l\x1b=\x1b[?104",
            b"9h\x1b[?1049l",
        );
        let (start, modes) = h.resume(0);
        assert_eq!(
            modes.unwrap(),
            "\x1b[?1h\x1b[?25l\x1b[?66h\x1b[?1002h\x1b[?1006h\x1b[?1049h\x1b[?2004h"
        );
        assert_eq!(&h.frame(start, 8)[8..], b"\x1b[?1049l");
        h.push(b"12345678");
        assert!(!h.resume(0).1.unwrap().contains("1049"));
        let mut h = truncated(b"\x1b[?1049;1000h\x1bc\x1b[?1h\x1b[?1l", b"");
        assert_eq!(h.resume(0).1.unwrap(), "");
    }

    #[test]
    fn fresh_renderers_resume_near_the_end_with_modes_at_that_boundary() {
        let mut h = History::default();
        h.push(b"short");
        assert_eq!(h.recent(256 * 1024), (0, None));

        let mut h = History::default();
        h.push(b"\x1b[?1049h\x1b[?25l");
        h.push(&vec![b'x'; 300 * 1024]);
        let (start, modes) = h.recent(256 * 1024);
        assert_eq!(h.end - start, 256 * 1024);
        assert_eq!(modes.unwrap(), "\x1b[?25l\x1b[?1049h");

        let mut h = History::default();
        let total = 300 * 1024;
        let target = total - 256 * 1024;
        let mut bytes = vec![b'x'; target - 2];
        bytes.extend_from_slice(b"\x1b[31m");
        bytes.resize(total, b'x');
        h.push(&bytes);
        let (start, _) = h.recent(256 * 1024);
        assert_eq!(start, (target + 3) as u64);
        assert_eq!(&h.frame(start, 1)[8..], b"x");
    }

    #[test]
    fn even_an_oversized_string_cannot_leak_its_tail() {
        let mut h = truncated(b"\x1b]", b"");
        assert_eq!(h.resume(0).0, h.end);
        h.push(b"tail\x1b");
        h.push(b"\\abc");
        assert_eq!(&h.frame(h.start(), 3)[8..], b"abc");
    }

    #[test]
    fn wrapped_frames_have_exact_byte_offsets() {
        let mut h = History::default();
        h.push(&vec![b'a'; CAPACITY]);
        h.push("中文".as_bytes());
        assert_eq!(h.start(), 6);
        let frame = h.frame(CAPACITY as u64 - 1, 7);
        assert_eq!(frame[..8], h.end.to_be_bytes());
        assert_eq!(&frame[8..], "a中文".as_bytes());
        assert_eq!(h.resume(u64::MAX), (6, Some(String::new())));
    }
}
