const EVENT_LIMIT: usize = 1024 * 1024;

pub(crate) struct SseDecoder {
    line: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
}

impl Default for SseDecoder {
    fn default() -> Self {
        Self {
            line: Vec::new(),
            data: Vec::new(),
            has_data: false,
        }
    }
}

impl SseDecoder {
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>, String> {
        let mut events = Vec::new();
        for &byte in chunk {
            if byte == b'\n' {
                let line = std::mem::take(&mut self.line);
                if let Some(event) = self.line(line)? {
                    events.push(event);
                }
            } else {
                self.line.push(byte);
                if self.line.len() > EVENT_LIMIT {
                    return Err("server event is too large".into());
                }
            }
        }
        Ok(events)
    }

    pub(crate) fn finish(&mut self) -> Result<Vec<String>, String> {
        let mut events = Vec::new();
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            if let Some(event) = self.line(line)? {
                events.push(event);
            }
        }
        if let Some(event) = self.event()? {
            events.push(event);
        }
        Ok(events)
    }

    fn line(&mut self, mut line: Vec<u8>) -> Result<Option<String>, String> {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty() {
            return self.event();
        }
        if line.starts_with(b":") {
            return Ok(None);
        }
        let colon = line.iter().position(|byte| *byte == b':');
        match colon {
            Some(colon) if &line[..colon] == b"data" => {}
            None if line == b"data" => {}
            _ => return Ok(None),
        }
        let mut value: &[u8] = colon.map_or(&[], |colon| &line[colon + 1..]);
        if value.first() == Some(&b' ') {
            value = &value[1..];
        }
        if self.has_data {
            self.data.push(b'\n');
        }
        self.data.extend_from_slice(value);
        self.has_data = true;
        if self.data.len() > EVENT_LIMIT {
            return Err("server event is too large".into());
        }
        Ok(None)
    }

    fn event(&mut self) -> Result<Option<String>, String> {
        if !self.has_data {
            return Ok(None);
        }
        self.has_data = false;
        let data = std::mem::take(&mut self.data);
        String::from_utf8(data)
            .map(Some)
            .map_err(|_| "server event is not UTF-8".into())
    }
}

pub(crate) struct ThinkFilter {
    state: ThinkState,
}

enum ThinkState {
    Start { position: usize },
    Inside { close_position: usize },
    Open,
}

const OPEN_TAG: &[u8] = b"<think>";
const CLOSE_TAG: &[u8] = b"</think>";

impl Default for ThinkFilter {
    fn default() -> Self {
        Self {
            state: ThinkState::Start { position: 0 },
        }
    }
}

impl ThinkFilter {
    pub(crate) fn push(&mut self, text: &str) -> String {
        let mut out = Vec::new();
        for byte in text.bytes() {
            match &mut self.state {
                ThinkState::Open => out.push(byte),
                ThinkState::Start { position: 0 } if byte.is_ascii_whitespace() => {}
                ThinkState::Start { position } => {
                    if byte == OPEN_TAG[*position] {
                        *position += 1;
                        if *position == OPEN_TAG.len() {
                            self.state = ThinkState::Inside { close_position: 0 };
                        }
                    } else {
                        out.extend_from_slice(&OPEN_TAG[..*position]);
                        out.push(byte);
                        self.state = ThinkState::Open;
                    }
                }
                ThinkState::Inside { close_position } => {
                    if byte == CLOSE_TAG[*close_position] {
                        *close_position += 1;
                        if *close_position == CLOSE_TAG.len() {
                            self.state = ThinkState::Open;
                        }
                    } else {
                        *close_position = usize::from(byte == CLOSE_TAG[0]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub(crate) fn finish(self) -> String {
        match self.state {
            ThinkState::Start { position } => {
                String::from_utf8_lossy(&OPEN_TAG[..position]).into_owned()
            }
            ThinkState::Inside { .. } | ThinkState::Open => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_split_anywhere_and_multiline_data_is_joined() {
        let wire = ": comment\r\ndata: one\ndata: 汉字\n\n";
        for split in 0..=wire.len() {
            let mut decoder = SseDecoder::default();
            let mut events = decoder.push(&wire.as_bytes()[..split]).unwrap();
            events.extend(decoder.push(&wire.as_bytes()[split..]).unwrap());
            events.extend(decoder.finish().unwrap());
            assert_eq!(events, vec!["one\n汉字"], "split {split}");
        }
    }

    #[test]
    fn last_event_does_not_need_a_blank_line() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"data: last").unwrap().is_empty());
        assert_eq!(decoder.finish().unwrap(), vec!["last"]);
    }

    #[test]
    fn bare_data_is_an_empty_value() {
        let mut decoder = SseDecoder::default();
        assert!(
            decoder
                .push(
                    b"data

"
                )
                .unwrap()
                .len()
                == 1
        );
    }

    #[test]
    fn think_tags_are_removed_across_chunks() {
        let mut filter = ThinkFilter::default();
        assert_eq!(filter.push("\n<th"), "");
        assert_eq!(filter.push("ink>secret</th"), "");
        assert_eq!(filter.push("ink>answer"), "answer");
        assert_eq!(filter.finish(), "");
    }

    #[test]
    fn unclosed_think_produces_no_text() {
        let mut filter = ThinkFilter::default();
        assert_eq!(filter.push("<think>secret"), "");
        assert_eq!(filter.finish(), "");
    }

    #[test]
    fn partial_non_tag_is_flushed() {
        let mut filter = ThinkFilter::default();
        assert_eq!(filter.push("<th"), "");
        assert_eq!(filter.finish(), "<th");
    }
}
