//! Ready answers to a question: buttons where the platform has them, numbers elsewhere.
use super::*;

/// Longer answers do not fit on a button of a phone, so the text lists them too.
const LABEL: usize = 28;

fn numbered(v: &TaskView, cap: Capabilities) -> bool {
    !v.choices.is_empty() && (!cap.buttons || v.choices.iter().any(|c| c.chars().count() > LABEL))
}

fn marked(choice: &str, index: usize, zh: bool) -> String {
    let mark = tr(zh, "（推荐）", " (recommended)");
    format!("{choice}{}", if index == 0 { mark } else { "" })
}

pub(super) fn text(v: &TaskView, cap: Capabilities, zh: bool) -> String {
    if !numbered(v, cap) {
        return String::new();
    }
    let mut text = String::new();
    for (i, choice) in v.choices.iter().enumerate() {
        text.push_str(&format!("\n{}. {}", i + 1, marked(choice, i, zh)));
    }
    text.push_str(tr(
        zh,
        "\n回复数字，或直接写你的回答。",
        "\nReply with a number or in your own words.",
    ));
    text
}

pub(super) fn buttons(v: &TaskView, cap: Capabilities, zh: bool) -> Vec<Button> {
    let numbered = numbered(v, cap);
    v.choices
        .iter()
        .enumerate()
        .map(|(i, choice)| {
            let label = if numbered {
                let mut short: String = choice.chars().take(LABEL).collect();
                if short.len() < choice.len() {
                    short.push('…');
                }
                format!("{}. {short}", i + 1)
            } else {
                marked(choice, i, zh)
            };
            Button {
                label,
                data: format!("choice-{}-{i}:{}", v.answered.len(), v.id),
            }
        })
        .collect()
}

/// The answer of a button, if it belongs to the question that is open now.
pub(super) fn pressed(v: &TaskView, kind: &str) -> Option<String> {
    let (asked, index) = kind.strip_prefix("choice-")?.split_once('-')?;
    (asked.parse() == Ok(v.answered.len()))
        .then(|| v.choices.get(index.parse::<usize>().ok()?).cloned())?
}

/// "2" for the second of the numbered answers. Other text is an answer of its own.
pub(super) fn picked(v: &TaskView, cap: Capabilities, text: &str) -> Option<String> {
    let text = text.trim();
    if !numbered(v, cap) || v.choices.iter().any(|choice| choice == text) {
        return None;
    }
    let digit = match text.trim_end_matches(['。', '.', '、', ')', '）']) {
        "1" | "１" => 0,
        "2" | "２" => 1,
        "3" | "３" => 2,
        "4" | "４" => 3,
        _ => return None,
    };
    v.choices.get(digit).cloned()
}
