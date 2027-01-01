//! The small answer dialect in agent-answer.js. No HTML, file names or
//! picture numbers typed by the model are interpreted as platform markup.
use super::{Button, Part, TaskView};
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

pub(super) fn plain(text: &str, buttons: Vec<Button>, limit: usize) -> Vec<Part> {
    let mut parts = split(vec![Span::plain(text)], limit);
    if let Some(Part::Text(_, keys)) = parts.last_mut() {
        *keys = buttons;
    }
    parts
}

pub(super) fn result(view: &TaskView, heading: &str, limit: usize) -> Vec<Part> {
    let mut spans = vec![Span::plain(heading)];
    spans.extend(blocks(
        view.summary.as_deref().unwrap_or_default(),
        &view.links,
    ));
    let mut parts = split(spans, limit);
    let mut pictures = Vec::new();
    for &(_, number) in &view.placements {
        if !pictures.contains(&number) && view.pictures.iter().any(|p| p.number == number) {
            pictures.push(number);
        }
    }
    parts.extend(
        pictures
            .chunks(10)
            .map(|album| Part::Pictures(album.to_vec())),
    );
    parts
}
