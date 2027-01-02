//! The small answer dialect in agent-answer.js. No HTML, file names or
//! picture numbers typed by the model are interpreted as platform markup.
use super::{Button, Capabilities, Outgoing, Part, TaskView};
use crate::agent::{sources::copied_address, sources::Links};
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(in crate::agent) struct Span {
    pub text: String,
    pub bold: bool,
    pub link: Option<String>,
}

impl Span {
    pub(super) fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    if !line.contains('|') {
        return None;
    }
    let mut cells: Vec<String> = Vec::new();
    for part in line.split('|') {
        if let Some(cell) = cells.last_mut().filter(|s| s.ends_with('\\')) {
            cell.pop();
            cell.push('|');
            cell.push_str(part);
        } else {
            cells.push(part.to_owned());
        }
    }
    if cells.len() < 2 {
        return None;
    }
    if cells[0].is_empty() {
        cells.remove(0);
    }
    if cells.last().is_some_and(String::is_empty) {
        cells.pop();
    }
    (!cells.is_empty()).then(|| cells.into_iter().map(|s| s.trim().into()).collect())
}

fn table(lines: &[&str]) -> Option<Vec<String>> {
    let header = cells(lines.first()?)?;
    let divider = cells(lines.get(1)?)?;
    (header.len() == divider.len()
        && divider.iter().all(|cell| {
            let line = cell.trim_matches(':');
            cell.len() >= 3 && line.len() >= 2 && line.bytes().all(|b| b == b'-')
        }))
    .then_some(header)
}

fn references(mut text: &str, bold: bool, links: &Links, spans: &mut Vec<Span>) {
    let mut push = |text: &str, link| {
        if !text.is_empty() {
            spans.push(Span {
                text: text.to_owned(),
                bold,
                link,
            });
        }
    };
    let mut skip = 0;
    while let Some(index) = text[skip..].find("(link ") {
        let i = skip + index;
        skip = i + 6;
        let Some((number, _)) = text[skip..].split_once(')') else {
            break;
        };
        if number.is_empty()
            || number.len() > 4
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        let (before, label) = text[..i]
            .strip_suffix(']')
            .and_then(|s| s.rsplit_once('['))
            .filter(|(_, label)| !label.is_empty() && !label.contains(']'))
            .unwrap_or((&text[..i], ""));
        push(before, None);
        if let Some(url) = links
            .numbered
            .get(&number.parse().unwrap())
            .and_then(|s| copied_address(s))
        {
            let host = reqwest::Url::parse(&url)
                .ok()
                .and_then(|u| u.host_str().map(String::from))
                .unwrap_or_default();
            let title = if label.is_empty() {
                url.clone()
            } else {
                format!("{label} ({host})")
            };
            push(&title, Some(url));
        } else {
            push(label, None);
        }
        text = &text[skip + number.len() + 1..];
        skip = 0;
    }
    // Visible http(s) addresses are also auto-linked by Telegram.
    push(text, None);
}

fn inline(mut line: &str, bold: bool, links: &Links, spans: &mut Vec<Span>) {
    while let Some((before, rest)) = line.split_once("**") {
        let Some((inside, after)) = rest.split_once("**") else {
            break;
        };
        references(before, bold, links, spans);
        if inside.is_empty() {
            spans.push(Span::plain("**"));
            line = rest;
        } else {
            references(inside, true, links, spans);
            line = after;
        }
    }
    references(line, bold, links, spans);
}

fn blocks(text: &str, links: &Links) -> Vec<Span> {
    let text = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "�");
    let lines: Vec<_> = text.split('\n').collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if i > 0 {
            spans.push(Span::plain("\n"));
        }
        if let Some(header) = table(&lines[i..]) {
            let start = i;
            i += 2;
            while i < lines.len() && cells(lines[i]).is_some() && table(&lines[i..]).is_none() {
                i += 1;
            }
            if header.len() > 20 || i - start > 501 || i == start + 2 {
                spans.push(Span::plain(lines[start..i].join("\n")));
                continue;
            }
            for (j, line) in lines[start + 2..i].iter().enumerate() {
                if j > 0 {
                    spans.push(Span::plain("\n\n"));
                }
                let mut row = cells(line).unwrap();
                if row.len() > header.len() {
                    let last = row.split_off(header.len() - 1).join(" ");
                    row.push(last);
                }
                for (n, title) in header.iter().enumerate() {
                    if n > 0 {
                        spans.push(Span::plain(", "));
                    }
                    inline(title, true, links, &mut spans);
                    spans.push(Span::plain(": "));
                    if let Some(cell) = row.get(n) {
                        inline(cell, false, links, &mut spans);
                    }
                }
            }
        } else {
            let line = lines[i];
            if let Some(heading) = ["# ", "## ", "### "]
                .iter()
                .find_map(|s| line.strip_prefix(s))
            {
                inline(heading, true, links, &mut spans);
            } else {
                let item = line.trim_start_matches([' ', '\t']);
                if let Some(content) = ["- ", "* ", "• "].iter().find_map(|s| item.strip_prefix(s))
                {
                    spans.push(Span::plain(format!(
                        "{}• ",
                        &line[..line.len() - item.len()]
                    )));
                    inline(content, false, links, &mut spans);
                } else {
                    inline(line, false, links, &mut spans);
                }
            }
            i += 1;
        }
    }
    spans
}

// Split visible text before escaping it. Intersect each cut with the style
// runs so that links and nested bold are independently balanced in each part.
fn split(spans: Vec<Span>, limit: usize) -> Vec<Part> {
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let mut out = Vec::new();
    let (mut start, mut index, mut base) = (0, 0, 0);
    while start < text.len() {
        let (mut units, mut paragraph, mut line, mut word) = (0, 0, 0, 0);
        let mut end = text.len();
        for (i, c) in text[start..].char_indices() {
            units += c.len_utf16();
            if units > limit {
                end = start
                    + [paragraph, line, word, i]
                        .into_iter()
                        .find(|n| *n > 0)
                        .unwrap_or(c.len_utf8());
                break;
            }
            if c.is_whitespace() {
                word = i + c.len_utf8();
                if c == '\n' {
                    if i > 0 && i == line {
                        paragraph = word;
                    }
                    line = word;
                }
            }
        }
        let mut part = Vec::new();
        while start < end {
            let span = &spans[index];
            let to = (base + span.text.len()).min(end);
            part.push(Span {
                text: text[start..to].into(),
                bold: span.bold,
                link: span.link.clone(),
            });
            start = to;
            if start == base + span.text.len() {
                base = start;
                index += 1;
            }
        }
        if part
            .iter()
            .any(|span| span.text.chars().any(|c| !c.is_whitespace()))
        {
            out.push(Part::Text(part, Vec::new()));
        }
    }
    out
}

fn flattened(spans: Vec<Span>) -> Vec<Span> {
    spans
        .into_iter()
        .map(|mut span| {
            if let Some(link) = span.link.take() {
                if span.text != link {
                    if !span.text.is_empty() {
                        span.text.push(' ');
                    }
                    span.text.push_str(&link);
                }
            }
            span.bold = false;
            span
        })
        .collect()
}

pub(super) fn picture_address(view: &TaskView, number: u8) -> Option<String> {
    let picture = view.pictures.iter().find(|p| p.number == number)?;
    view.links
        .pictures
        .get(&number)
        .or_else(|| {
            picture
                .page
                .as_ref()
                .and_then(|title| view.links.pages.get(title))
        })
        .and_then(|url| crate::agent::sources::copied_address(url))
}

fn picture_reference(view: &TaskView, number: u8, display: usize, zh: bool) -> String {
    let picture = view.pictures.iter().find(|p| p.number == number).unwrap();
    let caption = picture.caption.trim();
    let address = picture_address(view, number).unwrap_or_default();
    let detail = match (caption.is_empty(), address.is_empty()) {
        (false, false) => format!("{caption} {address}"),
        (false, true) => caption.into(),
        (true, false) => address,
        (true, true) => String::new(),
    };
    if zh {
        format!("图 {display}：{detail}")
    } else if detail.is_empty() {
        format!("Picture {display}:")
    } else {
        format!("Picture {display}: {detail}")
    }
}

// Keep captions and URLs out of the Markdown parser. A single opaque token
// per displayed picture also lets repeated placements share the same number.
struct PictureText {
    text: String,
    hidden: Vec<(String, String)>,
    numbered: bool,
}

fn chinese_edge(c: char) -> bool {
    super::han(c)
        || matches!(c, '\u{3000}'..='\u{303f}' | '\u{ff01}'..='\u{ff65}' | '“' | '”' | '‘' | '’' | '…' | '—')
}

fn inline_picture(out: &mut String, after: &str, n: usize, zh: bool) {
    out.truncate(out.trim_end().len());
    // Look through adjacent Markdown delimiters without moving them.
    let before = out.trim_end_matches("**");
    if !before.ends_with(|c: char| c.is_whitespace() || chinese_edge(c) || "([{".contains(c)) {
        out.push(' ');
    }
    out.push_str(if zh { "图 " } else { "picture " });
    out.push_str(&n.to_string());
    let after = after.trim_start_matches("**").trim_start_matches('[');
    if !after.is_empty()
        && !after
            .starts_with(|c: char| c.is_whitespace() || chinese_edge(c) || ".,:;!?)]}".contains(c))
    {
        out.push(' ');
    }
}

fn with_picture_references(
    view: &TaskView,
    pictures: &[u8],
    zh: bool,
    albums: bool,
) -> PictureText {
    let text = view.summary.as_deref().unwrap_or_default();
    if pictures.is_empty() {
        return PictureText {
            text: text.into(),
            hidden: Vec::new(),
            numbered: false,
        };
    }
    // Placements are ordered offsets in the original UTF-16 text. Walk it
    // once, before trimming spaces or normalizing line endings.
    let mut chars = text.chars();
    let mut units = 0;
    let mut placed = view
        .placements
        .iter()
        .filter_map(|&(position, number)| {
            let index = pictures.iter().position(|&p| p == number)?;
            while units < position {
                let Some(c) = chars.next() else { break };
                units += c.len_utf16();
            }
            Some((text.len() - chars.as_str().len(), index))
        })
        .peekable();
    let mut hidden = Vec::new();
    if !albums {
        let details: Vec<_> = pictures
            .iter()
            .enumerate()
            .map(|(i, &number)| picture_reference(view, number, i + 1, zh))
            .collect();
        let prefix = (0u32..)
            .map(|salt| format!("\u{e000}picture-{salt}-"))
            .find(|prefix| !text.contains(prefix) && !details.iter().any(|s| s.contains(prefix)))
            .unwrap();
        for (i, detail) in details.into_iter().enumerate() {
            hidden.push((format!("{prefix}{i}\u{e001}"), detail));
        }
    }

    let mut lines = Vec::new();
    let mut pending = Vec::new();
    let mut numbered = false;
    let mut start = 0;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.trim().is_empty() {
            lines.append(&mut pending);
        }
        let mut out = String::new();
        let mut at = 0;
        let mut standalone = false;
        while let Some((byte, i)) = placed.next_if(|&(byte, _)| byte <= start + raw.len()) {
            let pos = (byte - start).min(line.len());
            let before = &line[..pos];
            let after = line[pos..].trim_start();
            let inline = !before.trim().is_empty() && !after.is_empty();
            if !inline && albums {
                continue;
            }
            out.push_str(&line[at..pos.max(at)]);
            at = line.len() - after.len();
            if inline {
                numbered = true;
                inline_picture(&mut out, after, i + 1, zh);
                if !albums && !pending.contains(&hidden[i].0) {
                    pending.push(hidden[i].0.clone());
                }
            } else {
                standalone = true;
                if !out.trim().is_empty() {
                    lines.push(out.trim_end().to_owned());
                }
                out.clear();
                lines.push(hidden[i].0.clone());
            }
        }
        out.push_str(&line[at..]);
        if !standalone || !out.is_empty() {
            lines.push(out);
        }
        start += raw.len() + 1;
    }
    lines.append(&mut pending);
    PictureText {
        text: lines.join("\n"),
        hidden,
        numbered,
    }
}

fn unmask_picture_references(spans: &mut [Span], hidden: &[(String, String)]) {
    for span in spans {
        for (marker, reference) in hidden {
            if span.text.contains(marker) {
                span.text = span.text.replace(marker, reference);
            }
        }
    }
}

pub(super) fn plain(text: &str, buttons: Vec<Button>, limit: usize) -> Vec<Part> {
    let mut parts = split(vec![Span::plain(text)], limit);
    if let Some(Part::Text(_, keys)) = parts.last_mut() {
        *keys = buttons;
    }
    parts
}

pub(super) fn result(view: &TaskView, heading: &str, cap: Capabilities) -> Outgoing {
    let mut pictures = Vec::new();
    for &(_, number) in &view.placements {
        if !pictures.contains(&number) && view.pictures.iter().any(|p| p.number == number) {
            pictures.push(number);
        }
    }
    let zh = super::chinese(view.summary.as_deref().unwrap_or_default());
    let summary = with_picture_references(view, &pictures, zh, cap.albums);
    let mut spans = vec![Span::plain(heading)];
    spans.extend(blocks(&summary.text, &view.links));
    unmask_picture_references(&mut spans, &summary.hidden);
    if !cap.links_inside_text {
        spans = flattened(spans);
    }
    let mut out = Outgoing {
        task: view.id,
        conversation: Some(view.conversation),
        parts: split(spans, cap.max_length),
        ..Default::default()
    };
    if cap.albums && summary.numbered {
        let label = if zh { "图" } else { "Picture" };
        for (i, &number) in pictures.iter().enumerate() {
            out.picture_labels
                .insert(number, format!("{label} {} · ", i + 1));
        }
    }
    let size = if cap.albums { 10 } else { 1 };
    out.parts.extend(
        pictures
            .chunks(size)
            .map(|group| Part::Pictures(group.to_vec())),
    );
    out
}
