//! The small answer dialect in agent-answer.js. No HTML, file names or
//! picture numbers typed by the model are interpreted as platform markup.
use super::{Button, Capabilities, Part, TaskView};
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

fn picture_address(view: &TaskView, number: u8) -> Option<String> {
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

fn picture_reference(view: &TaskView, number: u8, zh: bool) -> Option<String> {
    let picture = view.pictures.iter().find(|p| p.number == number)?;
    let caption = picture.caption.trim();
    let address = picture_address(view, number).unwrap_or_default();
    let detail = match (caption.is_empty(), address.is_empty()) {
        (false, false) => format!("{caption} {address}"),
        (false, true) => caption.into(),
        (true, false) => address,
        (true, true) => String::new(),
    };
    let label = if zh {
        format!("图 {number}：{detail}")
    } else if detail.is_empty() {
        format!("Picture {number}:")
    } else {
        format!("Picture {number}: {detail}")
    };
    Some(label)
}

fn byte_at_utf16(text: &str, position: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= position {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn with_picture_references(text: &str, view: &TaskView) -> (String, Vec<(String, String)>) {
    let zh = super::chinese(text);
    let placed: Vec<_> = view
        .placements
        .iter()
        .filter_map(|&(position, number)| {
            picture_reference(view, number, zh).map(|reference| (position, number, reference))
        })
        .collect();
    if placed.is_empty() {
        return (text.into(), Vec::new());
    }
    let salt = (0u32..)
        .find(|salt| {
            placed.iter().all(|(_, number, reference)| {
                let marker = format!("\u{e000}picture-{salt}-{number}\u{e001}");
                !text.contains(&marker) && !reference.contains(&marker)
            })
        })
        .unwrap_or_default();
    let hidden: Vec<_> = placed
        .iter()
        .map(|(_, number, reference)| {
            (
                format!("\u{e000}picture-{salt}-{number}\u{e001}"),
                reference.clone(),
            )
        })
        .collect();
    let mut out = String::new();
    let mut at = 0;
    for ((position, _, _), (marker, _)) in placed.iter().zip(&hidden) {
        let byte = byte_at_utf16(text, *position).max(at);
        out.push_str(&text[at..byte]);
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push('\n');
        }
        out.push_str(marker);
        out.push('\n');
        at = byte;
    }
    out.push_str(&text[at..]);
    (out, hidden)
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

pub(super) fn result(view: &TaskView, heading: &str, cap: Capabilities) -> Vec<Part> {
    let (summary, hidden) = if cap.albums {
        (view.summary.clone().unwrap_or_default(), Vec::new())
    } else {
        with_picture_references(view.summary.as_deref().unwrap_or_default(), view)
    };
    let mut spans = vec![Span::plain(heading)];
    spans.extend(blocks(&summary, &view.links));
    unmask_picture_references(&mut spans, &hidden);
    if !cap.links_inside_text {
        spans = flattened(spans);
    }
    let mut parts = split(spans, cap.max_length);
    let mut pictures = Vec::new();
    for &(_, number) in &view.placements {
        if !pictures.contains(&number) && view.pictures.iter().any(|p| p.number == number) {
            pictures.push(number);
        }
    }
    if cap.albums {
        parts.extend(
            pictures
                .chunks(10)
                .map(|album| Part::Pictures(album.to_vec())),
        );
    } else {
        parts.extend(
            pictures
                .into_iter()
                .map(|number| Part::Pictures(vec![number])),
        );
    }
    parts
}
